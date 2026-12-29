"""Paired, single-host M2 experiment. Run only on trusted local fixtures."""
import argparse
import concurrent.futures
import contextlib
import hashlib
import http.client
import json
import os
from pathlib import Path
import platform
import selectors
import socket
import struct
import subprocess
import time
import tomllib
from collections import deque

MIB = 2**20
CLOCK = time.monotonic_ns
CONFIG = Path(__file__).resolve().parents[1] / "mvp.toml"
MODES = {"A": "stock", "B": "reporting", "B0": "passive"}


def check(condition, message):
    if not condition:
        raise RuntimeError(str(message))


def emit(file, **data):
    file.write(json.dumps(data, sort_keys=True) + "\n")
    file.flush()


def digest(path):
    with path.open("rb") as f:
        return hashlib.file_digest(f, "sha256").hexdigest()


def wait_until(ns):
    time.sleep(max(0, (ns - CLOCK()) / 1e9))


def fields(path):
    return {k: int(v) for k, v in (s.split() for s in path.read_text().splitlines())}


def meminfo(path, key):
    line = next(l for l in path.read_text().splitlines() if l.startswith(key + ":"))
    return int(line.split()[1]) * 1024


def available():
    return meminfo(Path("/proc/meminfo"), "MemAvailable")


def pressure():
    return int(next(l for l in Path("/proc/pressure/memory").read_text().splitlines()
                    if l.startswith("full ")).split("total=")[1])


def schedule(trace, seed, index, cycles):
    phase = int.from_bytes(hashlib.sha256(f"{seed}:{index}".encode()).digest()[:8], "big")
    # Start both actors within a one-second band for the paired WSL pilot.
    phase = phase % 100 * 10
    steps = []
    for iteration in range(cycles):
        for offset, tool, wait in zip(trace["offset_s"], trace["tools"], trace["after_exit"], strict=True):
            if tool == "edit":
                value = 1000 * (index + 1) + len(steps) + 1
            steps.append(dict(at_ms=phase + 1000 * (60 * iteration + offset), tool=tool,
                              value=value, wait=wait == "model"))
    return steps


@contextlib.contextmanager
def fleet(limit_mib=6144):
    membership = Path(next(l[3:] for l in Path("/proc/self/cgroup").read_text().splitlines()
                           if l.startswith("0::")))
    check(membership.name == "observer", "use systemd-run with DelegateSubgroup=observer")
    parent = Path("/sys/fs/cgroup") / membership.parent.relative_to("/")
    check(parent != Path("/sys/fs/cgroup") and not (parent/"cgroup.procs").read_text(),
          "expected empty delegated domain")
    enable = "+memory +cpu"
    (parent/"cgroup.subtree_control").write_text(enable)
    path = parent/"pageroost"
    path.mkdir()
    try:
        (path/"cgroup.subtree_control").write_text(enable)
        for name, size in [("memory.max", limit_mib*MIB), ("memory.swap.max", 0)]:
            (path/name).write_text(str(size))
            check(int((path/name).read_text()) == size, f"bad {name}")
        yield path
    finally:
        path.rmdir()


@contextlib.contextmanager
def connect(path):
    with socket.socket(socket.AF_UNIX) as s:
        s.settimeout(13)
        s.connect(str(path))
        s.sendall(b"CONNECT 5000\n")
        with s.makefile("rb") as stream:
            check(stream.readline(64).startswith(b"OK "), "vsock CONNECT failed")
            yield s, stream


def wire(path, payload, disconnect=False):
    data = json.dumps(payload).encode()
    with connect(path) as (s, stream):
        s.sendall(struct.pack(">I", len(data)) + data)
        if disconnect:
            return None
        size, = struct.unpack(">I", stream.read(4))
        check(0 < size <= 65536, "bad frame length")
        return json.loads(stream.read(size))


class VM:
    def __init__(self, slot, arm, leaf, info):
        self.slot, self.arm, self.leaf = slot, arm, leaf
        self.pid = info["vmm_pid"]
        self.root = Path(f"/srv/pageroost-{slot}/firecracker/{slot}/root")
        self.vsock = self.root/"vsock.sock"
        self.boot = info["guest"]["boot_id"]
        self.info = info
        self.sequence = 0

    def send(self, **action):
        result = wire(self.vsock, dict(version=1, boot_id=self.boot, action=action))
        check(result["boot_id"] == self.boot, "stale guest")
        return result

    def execute(self, tool, value=0, timeout_ms=10000):
        self.sequence += 1
        out = self.send(kind="exec", id=self.sequence, tool=tool, value=value, timeout_ms=timeout_ms)
        check(out["id"] == self.sequence and out["state"] == "exited" and
              out["exit"] == 0 and not out["truncated"] and not out["stderr"], out)
        expected = {"edit": f"edited {value}", "search": "65536", "build": "",
                    "test": f"PASS {value}", "verify": f"verified {value} {self.boot}",
                    "cache": f"cached {1088*MIB}", "hold": "touched 768 MiB", "burst": "touched 768 MiB"}
        check(out["stdout"].strip() == expected[tool], out)
        return out

    def probe(self):
        nonce = CLOCK()
        out = wire(self.vsock, dict(version=1, op="probe", nonce=nonce))
        check(out["nonce"] == nonce and out["boot_id"] == self.boot and out["reporting"] == (self.arm == "B"), out)
        return out["available_kib"] * 1024

    def api(self, method, path, body=None):
        with socket.socket(socket.AF_UNIX) as s:
            s.settimeout(2)
            s.connect(str(self.root/"api.sock"))
            conn = http.client.HTTPConnection("localhost")
            conn.sock = s
            conn.request(method, path, json.dumps(body) if body else None,
                         {"Content-Type": "application/json"})
            response = conn.getresponse()
            data = response.read()
            check(response.status in (200, 204), (response.status, data))
            return json.loads(data) if data else None


@contextlib.contextmanager
def launch(cli, cache, parent, slot, arm, *, policy="off", vm_type=VM, adaptive=None):
    base = Path(f"/srv/pageroost-{slot}")
    check(not base.exists(), f"{slot} in use")
    leaf = parent/slot
    leaf.mkdir()
    owner = None
    try:
        # Enter the leaf before staging images. Never move the observer or other services.
        with (leaf/"cgroup.procs").open("w") as group:
            fd = group.fileno()
            extra = [] if adaptive is None else [
                "--max-balloon-mib", str(adaptive["max_balloon_mib"]),
                "--idle-ms", str(adaptive["idle_ms"])]
            owner = subprocess.Popen([cli, "create", "--id", slot, "--cache", cache,
                                      "--profile", "offline-coding-v1", "--mode", MODES[arm], "--policy", policy, *extra],
                                     stdout=subprocess.PIPE, text=True, pass_fds=(fd,),
                                     preexec_fn=lambda: os.write(fd, b"0"))
        with selectors.DefaultSelector() as sel:
            sel.register(owner.stdout, selectors.EVENT_READ)
            check(sel.select(30), "boot timeout")
        info = json.loads(owner.stdout.readline())
        vm = vm_type(slot, arm, leaf, info)
        pids = (leaf/"cgroup.procs").read_text().split()
        check(str(vm.pid) in pids and str(owner.pid) in pids, ("bad membership", pids))
        check(info["guest"]["reporting"] == (arm == "B"), info)
        config = vm.api("GET", "/vm/config")
        check(bool(config.get("balloon")) == (arm != "A"), config.get("balloon"))
        if arm != "A":
            check(config["balloon"]["amount_mib"] == 0 and
                  config["balloon"]["free_page_reporting"] == (arm == "B"), config["balloon"])
        info["machine"] = config
        yield vm
        subprocess.run([cli, "destroy", slot], check=True, timeout=10)
        check(owner.wait(timeout=5) == 0, "VMM shutdown failure")
        check(not base.exists(), "residual jail")
    finally:
        if owner is not None and owner.poll() is None:
            owner.terminate()
            owner.wait(timeout=15)
        check(not (leaf/"cgroup.procs").read_text(), "residual VMM")
        leaf.rmdir()


def actor(vm, plan, start, file):
    waiting = 0
    for step in plan:
        due = start + step["at_ms"]*1000000
        wait_until(due)
        if waiting:
            check(vm.send(kind="wait_end", epoch=waiting)["state"] == "ok", "wait end failed")
            waiting = 0
        dispatched = CLOCK()
        budget = 10000 - (dispatched - due)//1000000
        check(budget > 0, "command already expired")
        out = vm.execute(step["tool"], step["value"], budget)
        end = CLOCK()
        emit(file, slot=vm.slot, arm=vm.arm, step=step, result=out, start_ns=dispatched-start,
             end_ns=end-start, latency_ms=(end-due)/1e6)
        check(end-due <= 10_000_000_000, "late command")
        if step["wait"]:
            waiting = vm.sequence
            check(vm.send(kind="wait_begin", epoch=waiting)["state"] == "ok", "wait begin failed")
    return waiting


def capture(vm, start, slow):
    leaf = vm.leaf
    now = CLOCK()
    charged = int((leaf/"memory.current").read_text())
    stat = fields(leaf/"memory.stat")
    row = dict(t_ns=now-start, charge=charged, anon=stat["anon"], file=stat["file"],
               kernel=stat["kernel"], cpu_us=fields(leaf/"cpu.stat")["usage_usec"])
    if slow:
        row.update(pss=meminfo(Path(f"/proc/{vm.pid}/smaps_rollup"),"Pss"), available=vm.probe())
    return row


def block(args, trial, arms, seed, control):
    root = args.out/trial
    root.mkdir()
    trace = tomllib.loads(CONFIG.read_text())["trace"]
    plans = {}
    for i, arm in enumerate(arms):
        slot = f"m{i+1}"
        plans[slot] = ([dict(at_ms=1000,tool="hold",value=0,wait=True)] if control
                       else schedule(trace, seed, i, args.cycles))
        if args.stage == "natural":
            # Retain original offsets and edit values. Begin the first wait after verify.
            plans[slot] = [dict(step,wait=True) if step["tool"]=="verify" else step
                           for step in plans[slot] if step["tool"]!="burst"]
    (root/"schedule.json").write_text(json.dumps(plans, sort_keys=True))
    duration = 42 if control else args.cycles*60
    print(f"Starting {trial} {arms} for {duration}s",flush=True)
    check(available() > 8*1024*MIB, "insufficient host headroom")
    with fleet() as parent, contextlib.ExitStack() as stack:
        vms = []
        for i, arm in enumerate(arms):
            if i:
                time.sleep(0.5)
            vm = stack.enter_context(launch(args.cli,args.cache,parent,f"m{i+1}",arm))
            vms.append(vm)
        check(len({v.boot for v in vms})==2, "duplicate generation")
        check(len({v.info["guest"]["image"] for v in vms})==1, "different init")
        (root/"boots.json").write_text(json.dumps({v.slot:v.info for v in vms},indent=2))
        if not control:
            for i,vm in enumerate(vms):
                for tool in ["edit","build","test","search"]:
                    vm.execute(tool, 700+i)
            for i,vm in enumerate(vms):
                vm.execute("verify",700+i)
        # Allow the reporting worker to settle before the common window.
        time.sleep(4)
        streams = {v.slot:stack.enter_context((root/f"{v.slot}.jsonl").open("x")) for v in vms}
        data = stack.enter_context((root/"samples.jsonl").open("x"))
        pool = stack.enter_context(concurrent.futures.ThreadPoolExecutor(max_workers=2))
        start = CLOCK()+500_000_000
        futures = [pool.submit(actor,v,plans[v.slot],start,streams[v.slot]) for v in vms]
        history = deque()
        low = None
        for n in range(duration*4+1):
            due = start+n*250_000_000
            wait_until(due)
            for f in futures:
                if f.done():
                    f.result()
            now = CLOCK()
            check(now-due<250_000_000,"missed sample slot")
            counters={v.slot:capture(v,start,n%4==0) for v in vms}
            free, psi = available(), pressure()
            low = (low or now) if free < 2048*MIB else None
            check(not low or now-low < 3e9,"host reserve breached")
            history.append((now,psi))
            if len(history)>40:
                then,prev=history.popleft()
                check((psi-prev)*1000/(now-then)<0.10, "host memory pressure")
            check(fields(parent/"memory.events")["oom"]==0 and
                  int((parent/"memory.swap.current").read_text())==0,"OOM/swap")
            emit(data,slot=n,t_ns=now-start,host_free=free,psi_us=psi,
                 fleet=int((parent/"memory.current").read_text()),vms=counters)
        for i,(vm,future) in enumerate(zip(vms,futures,strict=True)):
            epoch=future.result()
            if epoch:
                check(vm.send(kind="wait_end",epoch=epoch)["state"]=="ok","failed final wait")
            if not control:
                vm.execute("verify",plans[vm.slot][-1]["value"])
            check(vm.send(kind="status")["active"] is None,"active command at teardown")
    (root/"complete").write_text("ok\n")
    print(f"Completed {trial}",flush=True)


def main():
    parser=argparse.ArgumentParser(description=__doc__)
    parser.add_argument("cli",type=Path)
    parser.add_argument("cache",type=Path)
    parser.add_argument("out",type=Path)
    parser.add_argument("--cycles",type=int,default=1,choices=range(1,16))
    parser.add_argument("--stage",choices=["control","coding","both","natural"],default="both")
    args=parser.parse_args()
    args.out.mkdir(parents=True)
    manifest={"schema":1,"kernel":platform.release(),"ram":meminfo(Path("/proc/meminfo"),"MemTotal"),
        "config":digest(CONFIG),"cli":digest(args.cli),"image":(args.cache/"image/SHA256SUMS").read_text(),
        "firecracker":digest(args.cache/"bin/firecracker"),"jailer":digest(args.cache/"bin/jailer"),
        "cycles":args.cycles,"stage":args.stage,"interval_ms":250,"limit_mib":6144,
        "thp":Path("/sys/kernel/mm/transparent_hugepage/enabled").read_text().strip(),
        "tools":(args.cache/"image/versions").read_text(),"driver":digest(Path(__file__))}
    (args.out/"manifest.json").write_text(json.dumps(manifest,indent=2))
    if args.stage=="natural":
        for order in ("ab","ba"):
            block(args,f"natural-5-{order}",list(order.upper()),5,False)
        return
    if args.stage!="coding":
        block(args,"control-ab",["A","B"],5,True)
        block(args,"control-bb0",["B","B0"],5,True)
    if args.stage!="control":
        for seed,order in [(5,"ab"),(5,"ba"),(17,"ba"),(17,"ab")]:
            block(args,f"coding-{seed}-{order}",list(order.upper()),seed,False)


if __name__=="__main__":
    main()
