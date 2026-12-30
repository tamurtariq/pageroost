"""Verify M13 build permits, scheduled latency and the matched AC controls."""
import argparse
import json
from pathlib import Path
from statistics import mean
import sys

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from m11 import analyze as prior
from m9.analyze import BUDGET
from m11.analyze import counters, lines, load, metrics, power, require, write_csv
from m12.analyze import admission_metrics, available_rounds, failed_attempt, verify
from m13.run import (ELASTIC, ADMISSION, ARMS, BENCH, CYCLES, LEVELS, LIMITS, ROUNDS, SEEDS, SOURCES,
                     digest, plan, settings, verify_controls)


def validate(meta):
    require(meta["schema"] == 13 and meta["limit_mib"] == LIMITS and
            meta["interval_ms"] == 250 and meta["seed"] in SEEDS and
            meta["cycles"] == CYCLES and meta["arms"] == ARMS and
            meta["admission"] == ELASTIC and meta["selected"] == settings("Q"),
            "unexpected M13 configuration")
    require(meta["sources"] == {p: digest(BENCH/p) for p in SOURCES}, "runner drift")
    require(meta["orders"] == {str(n): [plan(n,r) for r in ROUNDS] for n in LEVELS}, "order drift")
    require(set(meta["binaries"]) == set(ARMS) and len(set(meta["binaries"].values())) == 4,
            "missing independent controls")
    return {name:value for value,name in (x.split() for x in meta["image"].splitlines())}["image-id"]


def replay(events, records):
    """Reconstruct each boot's estimator from guest profiles and audit global grants."""
    limits = ELASTIC["elastic"]
    floor, ceiling = limits["floor_ns"], limits["ceiling_ns"]
    base = ADMISSION["lanes"]
    models = {}
    live = []
    by_id = {(r["slot"], r["id"]): r for r in records}
    require(len(by_id) == len(records) and by_id.keys() == events.keys(), "missing build")
    for key in sorted(events, key=lambda k: events[k]["admission"]["admitted_ns"]):
        row = by_id[key]
        p = events[key]["admission"]
        e = p["elastic"]
        counters(p, ["next_cost_ns"])
        counters(e, ["peers", "limit", "cost_ns", "scan_ns", "checked_ns"])
        slot, seq = key
        last, cost, recent = models.get(slot, (0, floor, []))
        require(seq > last and row["cold"] == (last == 0), "boot sequence")
        require(e["cost_ns"] == cost, "wrong estimated cost")
        first = e["full_since_ns"]
        require((first is not None) == p["capacity_wait"], "missing capacity evidence")
        if first is not None:
            counters(e, ["full_since_ns"])
            require(p["queued_ns"] <= first <= e["scan_ns"], "invalid saturation time")
        require(p["queued_ns"] <= e["scan_ns"] <= e["checked_ns"] <= p["admitted_ns"],
                "out-of-order gate scan")
        age = 0 if first is None else e["checked_ns"] - first
        limit = min(limits["max_lanes"], base + age // cost)
        # A holder can release while the supervisor scans. Only leases
        # still held at grant time must be in its count.
        live = [end for end in live if end > p["admitted_ns"]]
        peers = e["peers"]
        require(len(live) <= peers < limit == e["limit"], "invalid admission")
        live.append(p["finished_ns"])
        row.update(peers=peers, allowed=limit, cost_ms=cost/1e6, capacity_age_ms=age/1e6,
                   relaxed=peers >= base)
        if last:
            elapsed = round(row["guest_ms"]*1000)*1000
            recent = (recent + [elapsed])[-limits["history"]:]
            excess = elapsed - min(recent) if peers else 0
            cost = max(floor, (3*cost + min(ceiling, excess))//4)
        require(p["next_cost_ns"] == cost, "incorrect feedback update")
        models[slot] = seq, cost, recent


def relaxation(rows):
    return dict(relaxed=sum(r["relaxed"] for r in rows),
                max_allowed=max(r["allowed"] for r in rows),
                mean_cost_ms=mean(r["cost_ms"] for r in rows))


def qualification(rows, native):
    """Score verified trials after aggregate() has checked their round IDs."""
    passes = sum(r["p99_ms"] <= BUDGET for r in rows)
    return dict(density_budget_ms=BUDGET, density_passes=passes,
                density_qualified=passes == len(ROUNDS),
                within_native_10pct=sum(r["p99_ms"] <= 1.10 * native[r["round"]]
                                        for r in rows))


def trial(folder,spec,n,meta,image,seen,trace):
    gated = spec["label"] in ("m12", "m13")
    adaptive = spec["label"] == "m13"
    row, batch = prior.trial(folder,spec,n,meta,image,seen,trace,static_candidate=gated)
    row["limit_mib"] = LIMITS[str(n)]
    row.update(verify(folder/spec["name"], gated, batch, settings=ELASTIC if adaptive else ADMISSION,
                      replay=replay if adaptive else None))
    if adaptive:
        row.update(relaxation([r for r in batch if not r["cold"]]))
    return row,batch


def read(root, levels, partial=False):
    meta = load(root/"manifest.json")
    image = validate(meta)
    original, same_guest = verify_controls(meta)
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
        native = {r["round"]: r["p99_ms"] for r in local if r["label"] == "native"}
        for label in ARMS:
            rows = [r for r in local if r["label"]==label]
            batch = [r for r in records if r["label"]==label]
            item = prior.aggregate(n,label,rows,batch,rounds=rounds)
            item.update(rounds=len(rounds),balanced=rounds==ROUNDS)
            item.update(qualification(rows, native))
            item["peak_dispatched"] = max(r["peak_dispatched"] for r in rows)
            warm = [r for r in batch if not r["cold"]]
            if label in ("m12", "m13"):
                item.update(admission_metrics(warm))
            if label == "m13":
                item.update(relaxation(warm))
            else:
                comparisons.append(dict(prior.compare(n,label,local,candidate="m13",rounds=rounds),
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
