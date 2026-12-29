"""M5 WSL density pilot. Run with systemd delegation from the repository root."""
import argparse
import concurrent.futures as futures
import contextlib
from collections import deque
import hashlib
import json
import os
from pathlib import Path
import platform
import shutil
import sys
import threading
import time

BENCH = Path(__file__).resolve().parents[1]
sys.path.insert(0,str(BENCH))
from m2 import run as host
from m2.run import CLOCK, MIB, check, digest, emit
from m3 import run as actor
from m3.arms import settings

LIMIT = 8192
PERIOD = 20000
BUILDS = 8
STEP = 250_000_000
LEVELS = (4,6,8)
ORDERS = {4:"BFA",6:"FAB",8:"ABF"}
SEEDS = (5,17)
RESERVE = 2048*MIB


def matrix(levels, seeds):
    for seed in seeds:
        for n in levels:
            order = ORDERS[n] if seed==5 else ORDERS[n][::-1]
            for arm in order:
                yield f"n{n}-s{seed}-{arm}",n,seed,arm


def schedule(index,seed,cycles):
    """Stable prefix as N grows. Half the guests do ordinary coding work."""
    roles = ("cache", "verify", "search", "verify")
    role = roles[(index + (2 if seed == 17 else 0)) % 4]
    phase = int.from_bytes(hashlib.sha256(f"{seed}:{index}".encode()).digest()[:4],"big")%45*10
    steps = []
    for cycle in range(cycles):
        start = cycle*PERIOD
        value = (index+1)*10000 + cycle*BUILDS
        def add(offset, tool, wait=False):
            steps.append(dict(at_ms=start+offset,tool=tool,value=value,wait=wait))
        add(phase,"edit")
        add(600+750*(index//2)+phase,role,True)
        for build in range(BUILDS):
            offset=12000+phase+build*900
            if build:
                value+=1
                add(offset-300,"edit")
            add(offset,"build")
            add(offset+350,"test")
    return steps


def guard(parent, health):
    now = CLOCK()
    pressure,free = host.pressure(),host.available()
    history = health["history"]
    history.append((now,pressure))
    while len(history)>1 and now-history[1][0]>=10**10:
        history.popleft()
    dt=now-history[0][0]
    if dt>=10**10:
        check((pressure-history[0][1])*1000/dt<.10,"full host memory pressure")
    health["low"] = (health["low"] or now) if free<RESERVE else None
    check(not health["low"] or now-health["low"]<3_000_000_000,"host reserve breached")
    events = host.fields(parent/"memory.events")
    swap = int((parent/"memory.swap.current").read_text())
    check(events["oom"]==events["oom_kill"]==swap==0,"fleet OOM or swap")
    return dict(free=free,psi_us=pressure,events=events,swap=swap)


def sleep_until(when, stop):
    check(not stop.wait(max(0,(when-CLOCK())/1e9)), "trial stopped")


def play(vm,steps,start,file,stop):
    waiting = None
    for step in steps:
        due = start+step["at_ms"]*1_000_000
        sleep_until(due,stop)
        wake = waiting is not None
        if wake:
            vm.signal(kind="wait_end",epoch=waiting)
            waiting=None
        dispatch = CLOCK()
        budget = 10000-(dispatch-due)//1_000_000
        check(budget>0,"queued past deadline")
        result=vm.execute(step["tool"],step["value"],budget)
        end=CLOCK()
        emit(file,step=step,arm=vm.arm,result=result,start_ns=dispatch-start,
             end_ns=end-start,latency_ms=(end-due)/1e6,wake_ms=(dispatch-due)/1e6,
             after_wait=wake)
        check(end-due<=10**10,"missed command deadline")
        if step["wait"]:
            waiting=vm.sequence
            vm.signal(kind="wait_begin",epoch=waiting)


def warm(vm,index):
    value=500+index
    for tool in ("edit","build","test"):
        vm.execute(tool,value)
    if vm.role != "verify":
        vm.execute("search",value)
        vm.execute("cache" if vm.role=="cache" else "burst")


def trial(args,name,n,seed,arm):
    out=args.out/name
    out.mkdir()
    plans={f"m{i+1}":schedule(i,seed,args.cycles) for i in range(n)}
    (out/"plans.json").write_text(json.dumps(plans,sort_keys=True))
    print("Starting",name,flush=True)
    check(shutil.disk_usage("/srv").free>8*1024*MIB,"insufficient jail storage")
    actor.warm_sources(args.cache)
    check(host.available()>LIMIT*MIB+RESERVE,"insufficient host headroom")
    health={"history":deque(),"low":None}
    stop=threading.Event()
    with host.fleet(LIMIT) as parent, contextlib.ExitStack() as stack:
        vms={}
        for i,slot in enumerate(plans):
            guard(parent,health)
            vm=stack.enter_context(actor.guest(args,parent,i,arm,out))
            vm.role=plans[slot][1]["tool"]
            vms[slot]=vm
            check(vm.slot==slot and vm.info["cid"]==52+i and vm.info["vmm_uid"]==61123+i,
                  "slot identity mismatch")
        check(len({vm.boot for vm in vms.values()})==n,"boot reused")
        (out/"boots.json").write_text(json.dumps({s:v.info for s,v in vms.items()},indent=2))
        print(name,"all guests ready",flush=True)
        # Create every supervisor before starting threads. Limit concurrent cold reads.
        with futures.ThreadPoolExecutor(max_workers=2) as workers:
            jobs=[workers.submit(warm,v,i) for i,v in enumerate(vms.values())]
            while any(not j.done() for j in jobs):
                guard(parent,health)
                time.sleep(.25)
            for j in jobs:
                j.result()
        for i,vm in enumerate(vms.values()):
            vm.execute("verify",500+i)
        streams={s:stack.enter_context((out/f"{s}.jsonl").open("x")) for s in vms}
        samples=stack.enter_context((out/"samples.jsonl").open("x"))
        pool=stack.enter_context(futures.ThreadPoolExecutor(max_workers=n))
        duration=args.cycles*PERIOD//1000
        start=CLOCK()+1_000_000_000
        (out/"window.json").write_text(json.dumps(dict(start=start,seconds=duration)))
        print(name,"measuring",duration,"seconds",flush=True)
        jobs=[pool.submit(play,v,plans[s],start,streams[s],stop) for s,v in vms.items()]
        try:
            for k in range(duration*4+1):
                due=start+k*STEP
                sleep_until(due,stop)
                for j in jobs:
                    if j.done():
                        j.result()
                stamp=CLOCK()
                check(stamp-due<STEP,"missed observation slot")
                charge=int((parent/"memory.current").read_text())
                stat=host.fields(parent/"memory.stat")
                cpu=host.fields(parent/"cpu.stat")["usage_usec"]
                leaves={s:host.capture(v,start,False) for s,v in vms.items()}
                if k%4==0:
                    for s,v in vms.items():
                        leaves[s]["pss"]=host.meminfo(Path(f"/proc/{v.pid}/smaps_rollup"),"Pss")
                emit(samples,slot=k,t_ns=stamp-start,charge=charge,cpu_us=cpu,
                     anon=stat["anon"],file_bytes=stat["file"],kernel=stat["kernel"],
                     vms=leaves,**guard(parent,health))
            for j in jobs:
                j.result()
        finally:
            stop.set()
        for slot,vm in vms.items():
            vm.execute("verify",plans[slot][-1]["value"])
            vm.health()
            if arm!="A":
                stats=vm.api("GET","/balloon/statistics")
                check(stats["target_mib"]==0 and stats["actual_mib"]<=16,stats)
        guard(parent,health)
    (out/"complete").write_text("ok\n")
    print("Completed",name,flush=True)


def main():
    ap=argparse.ArgumentParser(description=__doc__)
    for key in ("cli","cache","out"):
        ap.add_argument(key,type=Path)
    ap.add_argument("--levels",nargs="+",type=int,choices=LEVELS,default=LEVELS)
    ap.add_argument("--seeds",nargs="+",type=int,choices=SEEDS,default=SEEDS)
    ap.add_argument("--cycles",type=int,choices=range(1,16),default=2)
    args=ap.parse_args()
    check(len(set(args.levels))==len(args.levels) and len(set(args.seeds))==len(args.seeds),
          "duplicate trial")
    check(all(not Path(f"/srv/pageroost-m{i}").exists() for i in range(1,9)),"slot in use")
    args.out.mkdir(parents=True)
    image=args.cache/"image"
    runs=list(matrix(args.levels,args.seeds))
    manifest=dict(schema=3,levels=args.levels,seeds=args.seeds,trials=[t[0] for t in runs],
        cycles=args.cycles,limit_mib=LIMIT,interval_ms=250,adaptive=settings("F"),
        cpu=next(l.split(":",1)[1].strip() for l in Path("/proc/cpuinfo").read_text().splitlines()
                 if l.startswith("model name")),cpus=len(os.sched_getaffinity(0)),
        kernel=platform.release(),python=platform.python_version(),ram=host.meminfo(Path("/proc/meminfo"),"MemTotal"),
        image=(image/"SHA256SUMS").read_text(),tools=(image/"versions").read_text(),
        thp=Path("/sys/kernel/mm/transparent_hugepage/enabled").read_text().strip(),
        cli=digest(args.cli),firecracker=digest(args.cache/"bin/firecracker"),
        jailer=digest(args.cache/"bin/jailer"),fixture=digest(image/"bundle.sha256"),
        sources={p:digest(BENCH/p) for p in ("m5/run.py","m3/run.py","m3/arms.py","m2/run.py","mvp.toml")})
    (args.out/"manifest.json").write_text(json.dumps(manifest,indent=2))
    for spec in runs:
        try:
            trial(args,*spec)
        except BaseException as e:
            (args.out/spec[0]/"failure.json").write_text(json.dumps(dict(error=repr(e))))
            raise


if __name__=="__main__":
    main()
