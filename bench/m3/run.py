"""M3 paired pilots on the M2 fixture and jailer. Run in a delegated service."""
import argparse
import concurrent.futures
import contextlib
import json
import platform
import shutil
import socket
import struct
import sys
import time
import tomllib
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from m2 import run as m2
from m2.run import CLOCK, MIB, check, emit, wait_until, digest

from m3.arms import POLICIES, settings


class Managed(m2.VM):
    def send(self, **action):
        payload = json.dumps(dict(version=1, boot_id=self.boot, action=action)).encode()
        with socket.socket(socket.AF_UNIX) as s:
            s.settimeout(15)
            s.connect(str(self.base/"control.sock"))
            s.sendall(struct.pack(">I", len(payload)) + payload)
            with s.makefile("rb") as stream:
                size, = struct.unpack(">I", stream.read(4))
                check(0 < size <= 65536, "bad response")
                result = json.loads(stream.read(size))
        check(result["boot_id"] == self.boot, "wrong generation")
        return result

    def signal(self, **action):
        result = self.send(**action)
        check(result["state"] == "ok", result)
        return result

    def health(self):
        nonce = CLOCK()
        try:
            r = m2.wire(self.vsock, dict(version=1, op="probe", nonce=nonce))
        except ConnectionResetError:
            print(self.slot,"observer reconnecting for a fresh probe",flush=True)
            nonce = CLOCK()
            r = m2.wire(self.vsock, dict(version=1, op="probe", nonce=nonce))
        check(r["boot_id"] == self.boot and r["nonce"] == nonce and
              r["reporting"] == (self.arm != "A"), "inconsistent probe")
        a = r["activity"]
        check(a["oom"] == a["tool_oom"] == 0, "guest OOM")
        return r

    def probe(self):
        return self.health()["available_kib"] * 1024


@contextlib.contextmanager
def guest(args, parent, index, arm, out):
    slot = f"m{index+1}"
    with m2.launch(args.cli, args.cache, parent, slot, "A" if arm == "A" else "B",
                   policy=POLICIES[arm], vm_type=Managed, adaptive=settings(arm)) as vm:
        vm.arm = arm
        vm.base = Path(f"/srv/pageroost-{slot}")
        check(vm.info["policy"].lower() == POLICIES[arm], vm.info)
        check(vm.info.get("adaptive")==settings(arm), "unexpected controller settings")
        vm.health()
        # Keep the descriptor open even if the supervisor quarantines and unlinks its jail.
        with (vm.base/"policy.jsonl").open("rb") as log:
            try:
                yield vm
            finally:
                with (out/f"{slot}-policy.jsonl").open("xb") as dest:
                    shutil.copyfileobj(log,dest)


def plan(trace, index, n, seed):
    if trace in ("mixed", "natural", "unlabelled"):
        steps = m2.schedule(tomllib.loads(m2.CONFIG.read_text())["trace"], seed, index, 1)
        if trace == "natural":
            steps = [dict(s, wait=True) if s["tool"] == "verify" else s
                     for s in steps if s["tool"] != "burst"]
        if trace == "unlabelled":
            steps = [dict(s, wait=False) for s in steps]
        return steps, 60
    offsets = [(0, "edit", True), (3600, "build", False), (3900, "test", False)]
    period = 4
    if trace == "cache":
        period = 16
        offsets = [(0, "edit", False), (500, "search", False), (1500, "cache", True),
                   (11500, "build", False), (12500, "test", False), (13500, "search", False)]
    return [dict(at_ms=i*period*1000+offset, tool=tool, value=1000*(index+1)+i, wait=wait)
            for i in range(n) for offset, tool, wait in offsets], n*period


def replay(vm, steps, start, out):
    epoch = 0
    for step in steps:
        due = start+step["at_ms"]*1_000_000
        wait_until(due)
        if epoch:
            vm.signal(kind="wait_end", epoch=epoch)
            epoch = 0
        dispatch = CLOCK()
        budget = 10000-(dispatch-due)//1_000_000
        check(budget > 0, "expired before dispatch")
        result = vm.execute(step["tool"], step["value"], budget)
        end = CLOCK()
        emit(out, step=step, arm=vm.arm, result=result, start_ns=dispatch-start,
             end_ns=end-start, latency_ms=(end-due)/1e6, wake_ms=(dispatch-due)/1e6)
        check(end-due <= 10_000_000_000, "deadline miss")
        if step["wait"]:
            epoch = vm.sequence
            vm.signal(kind="wait_begin", epoch=epoch)
    return epoch


def warm_sources(cache):
    # Read the shared files in the observer before any VM leaf can fault them in.
    for directory, files in (("image", ("vmlinux","rootfs.ext4","work.ext4","image-id")),
                             ("bin", ("firecracker","jailer"))):
        for name in files:
            with (cache/directory/name).open("rb") as f:
                while f.read(1024*1024):
                    pass


def block(args, trace, order, n, seed=5):
    out = args.out/f"{trace}-{seed}-{order}"
    out.mkdir()
    steps, duration = zip(*(plan(trace,i,n,seed) for i in range(2)))
    check(m2.available() > 8*1024*MIB, "insufficient host memory")
    warm_sources(args.cache)
    print(out.name, duration[0], "seconds", flush=True)
    with m2.fleet() as parent, contextlib.ExitStack() as stack:
        vms = []
        for i,arm in enumerate(order):
            if i:
                time.sleep(.5)
            vms.append(stack.enter_context(guest(args,parent,i,arm,out)))
        check(vms[0].boot != vms[1].boot, "reused boot")
        for i,vm in enumerate(vms):
            for tool in ("edit","build","test","search"):
                vm.execute(tool, 700+i)
        for i,vm in enumerate(vms):
            vm.execute("verify",700+i)
        time.sleep(4)
        files = [stack.enter_context((out/f"{vm.slot}.jsonl").open("x")) for vm in vms]
        data = stack.enter_context((out/"samples.jsonl").open("x"))
        pool = stack.enter_context(concurrent.futures.ThreadPoolExecutor(2))
        start = CLOCK()+500_000_000
        meta = dict(start=start, order=order, duration=duration[0], trace=trace,
                    plans=steps, boots=[v.info for v in vms])
        (out/"block.json").write_text(json.dumps(meta))
        futures = [pool.submit(replay,v,s,start,f) for v,s,f in zip(vms,steps,files,strict=True)]
        history = m2.deque()
        for k in range(duration[0]*4+1):
            due = start+k*250_000_000
            wait_until(due)
            for f in futures:
                if f.done():
                    f.result()
            now = CLOCK()
            check(now-due < 250_000_000, "missed sample")
            counters = {v.slot:m2.capture(v,start,k%4==0) for v in vms}
            free, psi = m2.available(), m2.pressure()
            history.append((now,psi))
            if len(history)>40:
                then,prev=history.popleft()
                check((psi-prev)*1000/(now-then)<.1, "unsafe host pressure")
            check(free>2048*MIB and m2.fields(parent/"memory.events")["oom"]==0 and
                  int((parent/"memory.swap.current").read_text())==0, "pressure/OOM/swap")
            emit(data,slot=k,t_ns=now-start,vms=counters,host_free=free,psi_us=psi,
                 fleet=int((parent/"memory.current").read_text()))
        for vm,f,seq in zip(vms,futures,steps,strict=True):
            if epoch:=f.result():
                vm.signal(kind="wait_end",epoch=epoch)
            vm.execute("verify",seq[-1]["value"])
            vm.health()
            if vm.arm!="A":
                stats=vm.api("GET","/balloon/statistics")
                check(stats["target_mib"]==0 and stats["actual_mib"]<=16,stats)
    (out/"complete").write_text("ok\n")
    print("Completed",out.name,flush=True)


def parse():
    ap=argparse.ArgumentParser(description=__doc__)
    for name in ("cli","cache","out"):
        ap.add_argument(name,type=Path)
    ap.add_argument("--trials",nargs="+",required=True,help="trace:arms:cycles[:seed]")
    args=ap.parse_args()
    args.out.mkdir(parents=True)
    image=args.cache/"image"
    manifest=dict(kernel=platform.release(),cli=digest(args.cli),driver=digest(Path(__file__)),
                  arms=digest(Path(__file__).with_name("arms.py")),
                  adaptive={arm:settings(arm) for arm in POLICIES if settings(arm)},
                  m2=digest(Path(m2.__file__)),config=digest(m2.CONFIG),trials=args.trials,
                  image=(image/"SHA256SUMS").read_text(),bundle=digest(image/"bundle.sha256"),
                  firecracker=digest(args.cache/"bin/firecracker"),jailer=digest(args.cache/"bin/jailer"),
                  tools=(image/"versions").read_text(),ram=m2.meminfo(Path("/proc/meminfo"),"MemTotal"))
    (args.out/"manifest.json").write_text(json.dumps(manifest,indent=2))
    return args


if __name__=="__main__":
    args=parse()
    for trial in args.trials:
        name,arms,count,*seeds=trial.split(":")
        check(name in ("natural","mixed","unlabelled","wake","cache") and
              len(arms)==len(set(arms))==2 and set(arms)<=POLICIES.keys() and
              1<=int(count)<=100 and len(seeds)<=1 and
              (name in ("wake","cache") or int(count)==1), "bad trial")
        block(args,name,arms,int(count),int(seeds[0]) if seeds else 5)
