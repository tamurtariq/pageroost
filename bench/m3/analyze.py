"""Validate a full manifest, then report host charges and scheduled build latencies."""
import argparse
import csv
import json
from pathlib import Path
import statistics as st
import importlib.util
import sys

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from m3.arms import LIMITS, POLICIES, settings

# The M2 integration and quantile convention are shared. Avoid importing run.py
# as 'run' from the wrong benchmark when both test suites run in one interpreter.
M2 = Path(__file__).resolve().parents[1]/"m2/analyze.py"
spec = importlib.util.spec_from_file_location("m2analysis", M2)
metrics = importlib.util.module_from_spec(spec)
spec.loader.exec_module(metrics)
load, lines, require = metrics.load, metrics.lines, metrics.require
MIB = 1024**2
POLICY = {arm: policy.capitalize() for arm,policy in POLICIES.items()}


def check_limits(arm, info, events):
    if arm not in LIMITS:
        return
    # Pre-M4 supervisors exposed only the fixed E settings.
    if arm != "E" or "adaptive" in info:
        require(info.get("adaptive")==settings(arm), "controller settings drift")
    cap, idle = LIMITS[arm]
    start = None
    for event in events:
        if event["event"]=="command":
            kind = event["action"]["kind"]
            if kind=="wait_begin" and event["state"]=="ok":
                start = event["ns"]
            elif kind in ("wait_end","exec"):
                start = None
        if event["event"]=="inflate":
            # The event stamp follows the policy's integer-ms begin time.
            require(start is not None and idle-2 <= (event["ns"]-start)/1e6 < 30000,
                    "inflation outside declared idle window")
            require(event["amount"]<=cap, "inflation above configured cap")
            start = None


def verify_commands(boot, arm, plan, commands, first_id=6):
    require([c["step"] for c in commands] == plan, "missing or changed command")
    for i,c in enumerate(commands,first_id):
        r = c["result"]
        step = c["step"]
        expected = {"edit":f'edited {step["value"]}', "build":"", "test":f'PASS {step["value"]}',
                    "verify":f'verified {step["value"]} {boot}', "burst":"touched 768 MiB",
                    "cache":f"cached {1088*MIB}", "search":"65536"}
        require(c["arm"] == arm and r["boot_id"] == boot and r["id"] == i
                and r["exit"] == 0 and r["state"] == "exited" and not r["stderr"]
                and not r["truncated"] and r["stdout"].strip() == expected[step["tool"]],
                "bad command result or session")
        due = step["at_ms"]*1_000_000
        require(due <= c["start_ns"] <= c["end_ns"] <= due+10**10
                and abs(c["latency_ms"]-(c["end_ns"]-due)/1e6)<.0001, "bad command clock")


def actions(log, boot, arm, trace):
    pulse = POLICIES.get(arm) == "pulse"
    positive = False
    reached = False
    inflations = []
    restores = []
    settled = []
    vetoes = 0
    retries = 0
    probes = []
    for event in log:
        require(event["boot"] == boot, "foreign controller event")
        kind = event["event"]
        if kind == "probe":
            a = event["activity"]
            require(a["oom"] == a["tool_oom"] == 0, "guest OOM")
            probes.append(event)
        elif kind == "inflate":
            require((arm in LIMITS or arm in ("C","D")) and not positive and 128<=event["amount"]<=1024
                    and event["amount"]%64 == 0, "invalid or stacked target")
            require(trace!="unlabelled" or arm=="D", "inflated without wait")
            inflations.append(event)
            positive = True
            reached = False
        elif kind == "zero":
            require(positive and event["actual"]<=16 and event["elapsed_ns"]<=2e9,
                    "unconfirmed restoration")
            if event["reason"]=="settled":
                require(pulse and reached, "unverified early restoration")
            elif pulse and reached:
                raise ValueError("pulse held past settlement")
            restores.append(event)
            positive = False
        elif kind == "tick":
            settled_pulse = pulse and event["decision"]=='Restore("settled")'
            if positive and not reached and (settled_pulse or
                    (not pulse and "reduced" in event["decision"])):
                require(event["target"] == inflations[-1]["amount"] and
                        abs(event["actual"]-event["target"])<=16, "false settlement")
                settled.append((event["ns"]-inflations[-1]["ns"])/1e6)
                reached = True
            vetoes += "free_headroom" in event["decision"]
        elif kind == "retry":
            retries += 1
        elif kind == "command":
            if event["action"]["kind"]=="exec":
                require(not positive and event["actual"]<=16, "dispatch before restore")
        else:
            raise ValueError("unknown controller event")
    require(probes and not positive, "missing telemetry or unbalanced actuation")
    return dict(inflations=len(inflations), settled=len(settled), skipped=vetoes, retries=retries,
                settle_ms=st.median(settled) if settled else None,
                restore_ms=st.median(r["elapsed_ns"]/1e6 for r in restores) if restores else None,
                aborts=sum(r["reason"] not in ("arrival","settled") for r in restores),
                refaults=probes[-1]["activity"]["refaults"]-probes[0]["activity"]["refaults"])


def verify_machine(info, arm):
    device = info["machine"]["balloon"]
    machine = info["machine"]["machine-config"]
    require(info["policy"]==POLICY[arm] and info["guest"]["reporting"]==(arm!="A")
            and machine["mem_size_mib"]==2048 and machine["vcpu_count"]==1,
            "unexpected VM settings")
    if arm=="A":
        require(device is None, "stock has a balloon")
    else:
        require(device["amount_mib"]==0 and device["free_page_reporting"]
                and device["deflate_on_oom"] and device["stats_polling_interval_s"]==1
                and not device["free_page_hinting"], "unexpected balloon")


def inspect(folder, trace, order, count, seen):
    require((folder/"complete").is_file(), f"missing completion {folder}")
    meta = load(folder/"block.json")
    period = {"wake":4,"cache":16}.get(trace,60)
    duration = period*count
    require((meta["trace"],meta["order"],meta["duration"])==(trace,order,duration),"wrong run")
    history = lines(folder/"samples.jsonl")
    require([s["slot"] for s in history]==list(range(duration*4+1)), "sample loss")
    results = []
    series = []
    for index,arm in enumerate(order):
        slot = f"m{index+1}"
        info = meta["boots"][index]
        boot = info["guest"]["boot_id"]
        require(info["id"]==slot and boot not in seen, "slot or generation mismatch")
        seen.add(boot)
        verify_machine(info,arm)
        commands = lines(folder/f"{slot}.jsonl")
        plan = meta["plans"][index]
        require(len(plan)==count*{"wake":3,"cache":6,"natural":9}.get(trace,10),"plan length")
        verify_commands(boot,arm,plan,commands)
        events = lines(folder/f"{slot}-policy.jsonl")
        check_limits(arm,info,events)
        counters = actions(events,boot,arm,trace)
        samples = [s["vms"][slot] for s in history]
        require(all(("pss" in s)==("available" in s)==(i%4==0) for i,s in enumerate(samples)),
                "probe loss")
        def mean(key,start=0,end=duration):
            return metrics.weighted(samples,key,start,end)/MIB
        # Fixed last second before each planned wake or the window boundary.
        ends = [plan[i+1]["at_ms"]/1000 if i+1<len(plan) else duration
                for i,s in enumerate(plan) if s["wait"]]
        idle = [mean("charge",t-1,t) for t in ends]
        builds = [c for c in commands if c["step"]["tool"]=="build"]
        lat = [c["latency_ms"] for c in builds]
        results.append(dict(trial=folder.name,arm=arm,slot=slot,seconds=duration,
            max_balloon_mib=LIMITS.get(arm,(None,None))[0],idle_ms=LIMITS.get(arm,(None,None))[1],
            commands=len(commands),mean_mib=mean("charge"),idle_mib=st.mean(idle) if idle else None,
            peak_mib=max(s["charge"] for s in samples)/MIB,
            pss_mib=st.mean(s["pss"] for s in samples if "pss" in s)/MIB,
            anon_mib=mean("anon"),file_mib=mean("file"),
            cpu_s=(samples[-1]["cpu_us"]-samples[0]["cpu_us"])/1e6,
            builds=len(builds),build_ms=st.median(lat),p95_ms=metrics.quantile(lat,.95),
            guest_build_ms=st.median(c["result"]["elapsed_us"]/1000 for c in builds),
            **counters))
        series.append(dict(arm=arm,points=[[round(s["t_ns"]/1e9,3),round(s["charge"]/MIB,2)]
                                         for s in samples],
                           builds=[[c["step"]["at_ms"]/1000,round(c["latency_ms"],2)] for c in builds],
                           spans=[[(a["ns"]-meta["start"])/1e9,(z["ns"]-meta["start"])/1e9]
                                  for a,z in zip([e for e in events if e["event"]=="inflate"],
                                                 [e for e in events if e["event"]=="zero"],strict=True)]))
    # The M2 coding image is immutable and both work disks have the same size.
    # A large discrepancy means cold shared backing was charged to a VM leaf.
    skew = abs(results[0]["file_mib"]-results[1]["file_mib"])
    for row in results:
        row["balanced_files"] = skew <= 8
    return results,series,meta["plans"]


def analyze(root):
    manifest = load(root/"manifest.json")
    rows,seen,chart,plans = [],set(),{},{}
    for trial in manifest["trials"]:
        trace,order,n,*seed = trial.split(":")
        seed = seed[0] if seed else "5"
        name = f"{trace}-{seed}-{order}"
        require(name not in chart and len(set(order))==2, "duplicate run or arm")
        pair,chart[name],plan = inspect(root/name,trace,order,int(n),seen)
        key = trace,seed,n
        require(plans.setdefault(key,plan)==plan, "workload changed across slots")
        rows.extend(pair)
    with (root/"trials.csv").open("w",newline="",encoding="utf8") as dest:
        writer=csv.DictWriter(dest,fieldnames=list(rows[0]),lineterminator="\n")
        writer.writeheader()
        for row in rows:
            writer.writerow({k:round(v,5) if isinstance(v,float) else v for k,v in row.items()})
    (root/"summary.json").write_text(json.dumps(rows,indent=2)+"\n",encoding="utf8")
    return rows,chart


if __name__=="__main__":
    parser=argparse.ArgumentParser(description=__doc__)
    parser.add_argument("root",type=Path)
    args=parser.parse_args()
    results,_=analyze(args.root)
    for r in results:
        print(r["trial"],r["arm"],round(r["mean_mib"],2),"MiB",
              round(r["build_ms"],2),"ms median build",r["inflations"],"inflations")
