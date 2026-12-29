"""Recompute the M2 paired pilot from complete, verified attempts (stdlib only)."""
import argparse
import csv
import json
import math
import statistics as stats
from pathlib import Path

MIB = 1024**2


def require(cond, why):
    if not cond:
        raise ValueError(why)


def load(file):
    return json.loads(file.read_text(encoding="utf8"))


def lines(file):
    return [json.loads(row) for row in file.read_text(encoding="utf8").splitlines()]


def quantile(values, q):
    return sorted(values)[math.ceil(len(values)*q)-1]


def weighted(samples, key, start, stop):
    # Hold the preceding observation. Backfill the tiny initial callback delay only.
    times = [s["t_ns"]/1e9 for s in samples]
    require(start < stop and times[-1] >= stop, "incomplete measurement window")
    require(times[0] < .25 and all(0 < b-a < 1 for a,b in zip(times,times[1:])),
            "missing, duplicate or reversed samples")
    times[0] = 0
    return sum(s[key] * max(0, min(stop, b) - max(start, a))
               for s,a,b in zip(samples, times, times[1:])) / (stop-start)


def read_trial(path, cycles):
    control = path.name.startswith("control")
    duration = 42 if control else 60 * cycles
    require((path/"complete").is_file(), f"incomplete trial {path}")
    plan, boots = load(path/"schedule.json"), load(path/"boots.json")
    rows = lines(path/"samples.jsonl")
    require([r["slot"] for r in rows] == list(range(duration*4+1)), "missing sample slots")
    require(set(boots) == set(plan) == {"m1","m2"}, "missing VM")
    arms = {}
    for slot, info in boots.items():
        arm = {"Stock":"A","Passive":"B0","Reporting":"B"}[info["mode"]]
        require(arm not in arms and info["guest"]["reporting"] == (arm=="B"), "arm mismatch")
        machine = info["machine"]["machine-config"]
        require(machine["vcpu_count"] == 1 and machine["mem_size_mib"] == 2048,
                "unexpected guest size")
        device = info["machine"]["balloon"]
        require((device is None) == (arm=="A"), "balloon mismatch")
        if device:
            require(device["amount_mib"] == 0 and device["free_page_reporting"] == (arm == "B")
                    and device["deflate_on_oom"] and not device["free_page_hinting"]
                    and device["stats_polling_interval_s"] == 1, "device mutation")
        commands = lines(path/f"{slot}.jsonl")
        require([c["step"] for c in commands] == plan[slot], "lost or changed request")
        count = 9 if path.name.startswith("natural") else 10
        require(len(commands) == (1 if control else count*cycles), "unexpected job count")
        require(len({c["result"]["id"] for c in commands}) == len(commands), "duplicate request")
        for cmd in commands:
            result = cmd["result"]
            require(cmd["slot"] == slot and cmd["arm"] == arm and not result["stderr"]
                    and result["boot_id"] == info["guest"]["boot_id"] and
                    result["exit"] == 0 and result["state"] == "exited" and not result["truncated"]
                    and 0 < cmd["latency_ms"] <= 10000, "failed request or stale session")
        samples = [r["vms"][slot] for r in rows]
        require(all(("pss" in s) == ("available" in s) == (i % 4 == 0)
                    for i,s in enumerate(samples)), "missing or extra guest/PSS probe")
        def mean(key, start=0, end=duration):
            return weighted([s for s in samples if key in s], key,start,end)/MIB
        end = commands[0]["end_ns"]/1e9 if control else duration
        if control:
            require(duration-end>=30, "short post-release interval")
        stats_row = dict(trial=path.name,slot=slot,arm=arm,mean_mib=mean("charge"),
                         anon_mib=mean("anon"),file_mib=mean("file"),kernel_mib=mean("kernel"),
                         pss_mib=stats.mean(s["pss"] for s in samples if "pss" in s)/MIB,
                         peak_mib=max(s["charge"] for s in samples)/MIB,
                         tail_mib=mean("charge",duration-5),cpu_s=(samples[-1]["cpu_us"]-samples[0]["cpu_us"])/1e6,
                         commands=len(commands),peak_to_tail_mib=max(s["charge"] for s in samples)/MIB-mean("charge",duration-5))
        if control:
            stats_row["released_s"]=end
            stats_row["tail_available_mib"]=stats.mean(s["available"] for s in samples[-21:] if "available" in s)/MIB
        arms[arm] = (stats_row,commands,samples)
    return arms


def analyze(root):
    manifest=load(root/"manifest.json")
    cycles=manifest["cycles"]
    natural=manifest["stage"]=="natural"
    prefix="natural" if natural else "coding"
    names=(["natural-5-ab","natural-5-ba"] if natural else
           ["control-ab","control-bb0","coding-5-ab","coding-5-ba","coding-17-ba","coding-17-ab"])
    trials={name:read_trial(root/name,cycles) for name in names}
    coding=[name for name in names if name.startswith(prefix)]
    for seed in ((5,) if natural else (5,17)):
        require((root/f"{prefix}-{seed}-ab/schedule.json").read_bytes()==
                (root/f"{prefix}-{seed}-ba/schedule.json").read_bytes(),"changed replay")
    for n in names:
        expected={"B","B0"} if n=="control-bb0" else {"A","B"}
        require(set(trials[n])==expected, "unexpected arms")
        if n in coding:
            for slot,arm in zip(("m1","m2"),n.split("-")[-1].upper(),strict=True):
                require(trials[n][arm][0]["slot"]==slot,"incorrect crossover")
    guest_ids=[v["guest"]["boot_id"] for n in names for v in load(root/n/"boots.json").values()]
    require(len(set(guest_ids))==len(guest_ids),"reused guest")
    require(len({v["guest"]["image"] for n in names for v in load(root/n/"boots.json").values()})==1,
            "inconsistent init identity")
    summaries=[row for arms in trials.values() for row,_,_ in arms.values()]
    with (root/"trials.csv").open("w",encoding="utf8",newline="") as f:
        w=csv.DictWriter(f,fieldnames=list(summaries[0]))
        w.writeheader()
        w.writerows(summaries)
    aggregates={}
    for arm in ("A","B"):
        rows=[trials[n][arm][0] for n in coding]
        data=[c for n in coding for c in trials[n][arm][1]]
        agg={k:stats.mean(r[k] for r in rows) for k in
             ("mean_mib","peak_mib","pss_mib","tail_mib","anon_mib","file_mib","kernel_mib","cpu_s")}
        lat=[c["latency_ms"] for c in data]
        agg.update(commands=len(lat),median_ms=stats.median(lat),p95_ms=quantile(lat,.95),max_ms=max(lat))
        agg["tools"]={}
        for tool in sorted({c["step"]["tool"] for c in data}):
            values=[c["latency_ms"] for c in data if c["step"]["tool"]==tool]
            agg["tools"][tool]={"n":len(values),"median_ms":stats.median(values),"max_ms":max(values)}
        aggregates[arm]=agg
    a,b=aggregates["A"],aggregates["B"]
    paired=[100*(1-trials[n]["B"][0]["mean_mib"]/trials[n]["A"][0]["mean_mib"]) for n in coding]
    summary=dict(arms=aggregates,mean_saved_mib=a["mean_mib"]-b["mean_mib"],
                 savings_pct=100*(1-b["mean_mib"]/a["mean_mib"]),paired_pct=paired,
                 controls=[r for r in summaries if r["trial"].startswith("control")])
    (root/"summary.json").write_text(json.dumps(summary,indent=2)+"\n",encoding="utf8")
    return summary, trials, cycles


if __name__ == "__main__":
    parser=argparse.ArgumentParser(description=__doc__)
    parser.add_argument("root",type=Path)
    options=parser.parse_args()
    report,_,_=analyze(options.root)
    print(json.dumps(report,indent=2))
