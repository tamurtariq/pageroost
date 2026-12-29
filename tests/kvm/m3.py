"""M3 diagnostic gates. Invoke like run.py with CLI, cache and new output directory."""
import argparse
import json
import subprocess
import sys
import time
from pathlib import Path

sys.path.insert(0,str(Path(__file__).resolve().parents[2]/"bench/m3"))
from run import check, guest, m2


def events(vm):
    return [json.loads(l) for l in (vm.base/"policy.jsonl").read_text().splitlines() if l.endswith("}")]


def check_control(args):
    with m2.fleet() as parent, guest(args,parent,0,"C",args.out) as vm, guest(
            args,parent,1,"S",args.out) as shadow:
        def cli(*parts):
            return json.loads(subprocess.check_output([args.cli, *parts], timeout=15))

        for g in (vm,shadow):
            g.execute("edit",31)
            g.execute("build")
        vm.signal(kind="worker",enabled=True)
        vm.signal(kind="wait_begin",epoch=1)
        shadow.signal(kind="wait_begin",epoch=1)
        first=vm.health()["activity"]["worker"]
        time.sleep(4.3)
        last=vm.health()["activity"]["worker"]
        check(last>first and not any(e["event"]=="inflate" for e in events(vm)),
              "active worker did not veto reclamation")
        check(any("WouldInflate" in e.get("decision","") for e in events(shadow)) and
              not any(e["event"]=="inflate" for e in events(shadow)), "shadow wrote or did not evaluate")
        vm.signal(kind="wait_end",epoch=1)
        vm.signal(kind="worker",enabled=False)
        shadow.signal(kind="wait_end",epoch=1)
        print("Tracked worker",first,last,"and shadow mode passed")
        # Same slot may never be reattached by a second controller.
        other=subprocess.run([args.cli,"create","--cache",args.cache,"--id",vm.slot,
                              "--profile","offline-coding-v1","--policy","declared"],
                             capture_output=True,text=True,timeout=5)
        check(other.returncode!=0 and "session already exists" in other.stderr,"slot ownership")
        vm.execute("test",31)
        cli("wait-begin","m1","2")
        check(vm.send(kind="wait_end",epoch=1)["state"]=="stale","stale epoch accepted")
        deadline=time.monotonic()+6
        while time.monotonic()<deadline:
            state=vm.api("GET","/balloon/statistics")
            if state["target_mib"]>0:
                break
            time.sleep(.01)
        check(state["target_mib"]==1024,"no real inflation")
        check(cli("exec","m1","--tool","test","--value","31")["stdout"]=="PASS 31\n",
              "failed implicit wake")
        vm.sequence+=1
        check(cli("status","m1")["waiting"] is None,"stale wait")
        vm.execute("verify",31)
        shadow.execute("test",31)
        state=vm.api("GET","/balloon/statistics")
        check(state["target_mib"]==0 and state["actual_mib"]<=16,"unsafe restore")
        actions=[e["event"] for e in events(vm) if e["event"] in ("inflate","zero")]
        check(actions==["inflate","zero"],actions)
        print("Exclusive controller, stale epoch, direct wake, state and zero confirmed")


if __name__=="__main__":
    ap=argparse.ArgumentParser(description=__doc__)
    for name in ("cli","cache","out"):
        ap.add_argument(name,type=Path)
    args=ap.parse_args()
    args.out.mkdir(parents=True)
    check_control(args)
