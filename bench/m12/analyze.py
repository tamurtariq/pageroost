"""Verify M12 build permits, scheduled latency and the matched AC controls."""
import argparse
import json
from pathlib import Path
from statistics import mean
import sys

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from m11 import analyze as prior
from m11.analyze import counters, lines, load, metrics, power, require, write_csv
from m12.run import (ADMISSION, ARMS, BENCH, CYCLES, LEVELS, LIMITS, ROUNDS, SEEDS, SOURCES,
                     digest, plan, settings)


def validate(meta):
    require(meta["schema"] == 12 and meta["limit_mib"] == LIMITS and
            meta["interval_ms"] == 250 and meta["seed"] in SEEDS and
            meta["cycles"] == CYCLES and meta["arms"] == ARMS and
            meta["admission"] == ADMISSION and meta["selected"] == settings("Q"),
            "unexpected M12 configuration")
    require(meta["sources"] == {p: digest(BENCH/p) for p in SOURCES}, "runner drift")
    require(meta["orders"] == {str(n): [plan(n,r) for r in ROUNDS] for n in LEVELS}, "order drift")
    require(set(meta["binaries"]) == set(ARMS) and len(set(meta["binaries"].values())) == 4,
            "missing independent controls")
    return {name:value for value,name in (x.split() for x in meta["image"].splitlines())}["image-id"]


def permits(events, *, lanes=ADMISSION['lanes']):
    """Replay one shared monotonic clock and all lane holds across the fleet."""
    previous = None
    released = [0]*lanes
    for e in sorted(events,key=lambda x:x["admission"]["admitted_ns"]):
        p = e["admission"]
        counters(p, ["lane","queued_ns","admitted_ns","prior_ns","finished_ns","stagger_ns","retries"])
        lane, queued, granted = p["lane"], p["queued_ns"], p["admitted_ns"]
        require(lane < len(released) and released[lane] <= granted, "double-booked permit")
        require(e["received_ns"] <= queued <= granted <= e["dispatch_ns"] <= p["finished_ns"] <= e["ns"],
                "build outside permit")
        require(p["prior_ns"] <= granted and (previous is None or previous == p["prior_ns"]),
                "broken admission sequence")
        require(granted-queued < min(ADMISSION["queue_ns"],e["action"]["timeout_ms"]*10**6),
                "late admission")
        due = min(p["prior_ns"] + ADMISSION["gap_ns"], queued + ADMISSION["stagger_ns"])
        require(granted >= due and p["stagger_ns"] <= min(granted-queued,ADMISSION["stagger_ns"]),
                "spacing budget mismatch")
        require(type(p["capacity_wait"]) is bool and
                (p["retries"] > 0 or (not p["capacity_wait"] and not p["stagger_ns"])),
                "invalid retry receipt")
        released[lane] = p["finished_ns"]
        previous = granted


def concurrency(rows):
    # Half-open intervals. A release at a timestamp precedes a new start.
    edges = [(r[k],delta) for r in rows for k,delta in (("dispatch_ns",1),("done_ns",-1))]
    peak = active = 0
    for _,delta in sorted(edges):
        active += delta
        require(active >= 0, "invalid dispatch interval")
        peak = max(peak,active)
    return peak


def admission_metrics(rows):
    elapsed = [r["admit_ms"] for r in rows]
    return dict(staggered=sum(r["stagger_ms"]>0 for r in rows),
                capacity_waits=sum(r["capacity_wait"] for r in rows),
                mean_admit_ms=mean(elapsed), p99_admit_ms=metrics.quantile(elapsed,.99),
                max_admit_ms=max(elapsed), max_stagger_ms=max(r["stagger_ms"] for r in rows))


def verify(path, candidate, records, *, settings=ADMISSION, replay=None):
    lanes = settings.get("elastic", {}).get("max_lanes", settings["lanes"])
    events = {}
    for slot,boot in load(path/"boots.json").items():
        require(boot.get("build_admission") == (settings if candidate else None),
                "admission configuration drift")
        for e in lines(path/f"{slot}-policy.jsonl"):
            require(e["event"]!="admission_timeout", "admission timeout")
            build = e["event"]=="command" and e["action"].get("tool")=="build"
            require((e.get("admission") is not None) == (candidate and build),
                    "missing or unexpected admission")
            if build:
                key = slot,e["action"]["id"]
                require(key not in events,"duplicate receipt")
                events[key] = e
    if candidate:
        permits(events.values(), lanes=lanes)
        if replay:
            replay(events, records)
    for row in records:
        e = events.pop((row["slot"],row["id"]))
        row["dispatch_ns"] = e["dispatch_ns"]
        row["done_ns"] = e["ns"]
        if candidate:
            p = e["admission"]
            row.update(done_ns=p["finished_ns"],lane=p["lane"],
                       admit_ms=(p["admitted_ns"]-p["queued_ns"])/1e6,
                       stagger_ms=p["stagger_ns"]/1e6,capacity_wait=p["capacity_wait"])
        require(row["start_ns"] <= row["dispatch_ns"] < row["done_ns"] <= row["end_ns"],
                "dispatch outside host sample")
    require(not events,"orphan receipt")
    timed = [r for r in records if not r["cold"]]
    peak = concurrency(timed)
    out = dict(peak_dispatched=peak)
    if candidate:
        require(peak<=lanes, "concurrency cap exceeded")
        out.update(admission_metrics(timed))
    return out


def trial(folder,spec,n,meta,image,seen,trace):
    candidate = spec["label"]=="m12"
    row, batch = prior.trial(folder,spec,n,meta,image,seen,trace,static_candidate=candidate)
    row["limit_mib"] = LIMITS[str(n)]
    row.update(verify(folder/spec["name"],candidate,batch))
    return row,batch


def failed_attempt(folder):
    """Preserve backpressure and any completed controls outside matched statistics."""
    order = lines(folder/"order.jsonl")
    excluded = []
    rejected = 0
    peak_hold = 0
    for spec in order:
        path = folder/spec["name"]
        for journal in path.glob("m*-policy.jsonl"):
            for event in lines(journal):
                rejected += event["event"] == "admission_timeout"
                p = event.get("admission")
                if p:
                    peak_hold = max(peak_hold,p["finished_ns"]-p["admitted_ns"])
        if (path/"complete").exists():
            times = [e["latency_ms"] for f in path.glob("m[1-8].jsonl")
                     for e in lines(f) if e["step"]["tool"]=="build"]
            excluded.append(f'{spec["label"]} {metrics.quantile(times,.99):.2f} ms')
    return dict(failed_arm="power" if folder.with_suffix(".offline").exists() else order[-1]["label"],
                admission_timeouts=rejected,
                max_hold_ms=peak_hold/1e6,excluded_p99=" / ".join(excluded))


def available_rounds(root,n,failures):
    """Only an uninterrupted prefix of complete blocks can be reported early."""
    done = []
    for r in ROUNDS:
        attempts = [p for p in root.glob(f"n{n}-r{r}-a*") if p.is_dir()]
        if any((p/"complete").exists() for p in attempts):
            require(len(done)==r-1, "gap in rounds")
            done.append(r)
        else:
            for p in sorted(attempts):
                require((p/"failed").is_file(),"interrupted block has no failure marker")
                failures.append(dict(block=p.name,error=(p/"failed").read_text().strip()))
    require(len(done)>=2, "need at least two complete rounds")
    return tuple(done)


def read(root, levels, partial=False):
    meta = load(root/"manifest.json")
    image = validate(meta)
    old = load(BENCH/"results/m11-manifest.json")
    original = {k:v == old["binaries"][k] for k,v in meta["binaries"].items() if k!="m12"}
    same_guest = all(meta[k] == old[k] for k in ("image","fixture","firecracker","jailer"))
    trials, builds, failures, summary, comparisons, seen = [],[],[],[],[],set()
    for n in levels:
        local, records = [],[]
        rounds = available_rounds(root,n,failures) if partial else ROUNDS
        for number in rounds:
            folder = prior.block(root,n,number,failures,design=plan)
            trace = power(folder)
            for spec in plan(n,number):
                row, batch = trial(folder,spec,n,meta,image,seen,trace)
                local.append(row)
                records.extend(batch)
        for label in ARMS:
            rows = [r for r in local if r["label"]==label]
            batch = [r for r in records if r["label"]==label]
            item = prior.aggregate(n,label,rows,batch,rounds=rounds)
            item.update(rounds=len(rounds),balanced=rounds==ROUNDS)
            item["peak_dispatched"] = max(r["peak_dispatched"] for r in rows)
            if label=="m12":
                item.update(admission_metrics([r for r in batch if not r["cold"]]))
            else:
                comparisons.append(dict(prior.compare(n,label,local,candidate="m12",rounds=rounds),
                                        rounds=len(rounds),balanced=rounds==ROUNDS))
            summary.append(item)
        trials.extend(local)
        builds.extend(records)
    for failure in failures:
        failure.update(failed_attempt(root/failure["block"]))
    return dict(meta=meta, original_controls=original, original_guest=same_guest,
                trials=trials,summary=summary,comparisons=comparisons,failures=failures), builds


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("root",type=Path)
    parser.add_argument("--levels",type=int,nargs="+",choices=LEVELS,default=LEVELS)
    parser.add_argument("--out",type=Path,required=True)
    parser.add_argument("--partial", action="store_true", help="Report an incomplete design with at least two matched rounds per level")
    args = parser.parse_args()
    data, builds = read(args.root,args.levels,args.partial)
    args.out.mkdir(exist_ok=True,parents=True)
    for key in ("trials","comparisons","summary","failures"):
        write_csv(args.out/f"{key}.csv",data[key])
    write_csv(args.out/"builds.csv",builds)
    (args.out/"summary.json").write_text(json.dumps(data,indent=2)+"\n",encoding="utf8")
    template = Path(__file__).with_name("report.html").read_text(encoding="utf8")
    report = template.replace("__DATA__",json.dumps(data).replace("<",r"\u003c"))
    (args.out/"report.html").write_text(report,encoding="utf8")
    print((args.out/"comparisons.csv").read_text())


if __name__=="__main__":
    main()
