"""Validate the M9 counterbalanced pilot and replay affinity decisions from raw logs."""
import argparse
import json
from pathlib import Path
from statistics import mean, median
import sys

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from m5.analyze import inspect, lines, load, metrics, require, write_csv
from m6.analyze import baseline
from m7.analyze import audit
from m8.analyze import placement, deltas, scheduling
from m9.run import ARMS, BENCH, CYCLES, LEVELS, LIMIT, SEEDS, SOURCES, digest, plan, settings

BUDGET = baseline()[8, "B"]["p99_ms"] * 1.10


def validate(meta):
    require(meta["schema"] == 9 and meta["limit_mib"] == LIMIT and
            meta["interval_ms"] == 250 and meta["seed"] in SEEDS and
            meta["cycles"] == CYCLES and meta["arms"] == ARMS and
            meta["selected"] == settings("Q"), "wrong M9 configuration")
    require(meta["sources"] == {p: digest(BENCH/p) for p in SOURCES}, "runner drift")
    require(meta["orders"] == {str(n): plan(n) for n in LEVELS}, "order drift")
    require(set(meta["binaries"]) == set(ARMS) and len(set(meta["binaries"].values())) == 3,
            "missing independent controls")
    require(len(set(meta["topology"].values())) > 1, "need multiple cores")
    hashes = {name: value for value, name in
              (line.split() for line in meta["image"].splitlines())}
    return hashes["image-id"]


def replay(events, measured, *, isolate=False, classify=None):
    """Replay every successful build, including the cold warmup build."""
    wide, streak, last = False, 0, 0
    switches, used = [], set()
    counts = dict(wide_builds=0, acute=0, sustained=0, recovered=0, warm_widen=0)
    for event in events:
        if event["event"] != "command" or event["action"].get("tool") != "build":
            require(event.get("cpu") is None, "placement change outside a build")
            continue
        x = event["cpu"]
        require(last < event["dispatch_ns"] <= x["start_ns"] <= x["end_ns"] <= event["ns"],
                "invalid placement clock")
        last = event["ns"]
        require(x["was_wide"] is wide and min(x["runtime_ns"], x["elapsed_us"], x["wait_ns"]) >= 0,
                "wrong starting state or negative counters")
        ident = event["action"]["id"]
        if ident in measured:
            require(measured[ident] == x["elapsed_us"] and ident not in used, "build result mismatch")
            used.add(ident)
            counts["wide_builds"] += int(wide)
        else:
            require(ident == 2 and not used, "unexpected unmeasured build")
            if isolate:
                require(x["reason"] == "cold_start" and x["wide"] is False,
                        "cold build trained the controller")
                continue
        reason = "hold"
        if classify:
            severe, pressure, healthy = classify(x)
        else:
            severe = x["wait_ns"] >= 4000000 or x["elapsed_us"] >= 70000
            pressure = x["wait_ns"] >= 1000000 or x["elapsed_us"] >= 55000
            healthy = x["elapsed_us"] <= 48000 and x["wait_ns"] <= 500000
        if wide:
            streak = streak+1 if healthy else 0
            if streak == 3:
                reason = "recovered"
        else:
            streak = streak+1 if pressure else 0
            if severe:
                reason = "acute"
            elif streak == 2:
                reason = "sustained"
        if reason != "hold":
            wide, streak = not wide, 0
            switches.append((x["start_ns"], x["end_ns"], wide))
            counts[reason if ident in measured else "warm_widen"] += 1
        require(x["reason"] == reason and x["wide"] is wide, "invalid placement decision")
    require(used == set(measured), "missing CPU evidence")
    return counts, switches


def check_masks(snaps, tid, home, full, switches):
    """A mask read overlapping a change may see either side of that change."""
    previous, wide, cursor = 0, False, 0
    for snap in snaps:
        lower, upper = snap["before_ns"], snap["after_ns"]
        require(snap["tid"] == tid and previous <= lower <= upper, "invalid vCPU observation")
        previous = upper
        while cursor < len(switches) and switches[cursor][1] < lower:
            wide = switches[cursor][2]
            cursor += 1
        valid = [full if wide else home]
        if cursor < len(switches) and switches[cursor][0] <= upper:
            valid = [full, home]
        require(snap["allowed"] in valid, "unexplained CPU mask")


def adaptive(path, topology, boots, samples, *, isolate=False, classify=None):
    cpus = placement(topology)
    full = sorted(cpus)
    totals, tids = {}, set()
    for slot, boot in boots.items():
        cpu = cpus[int(slot[1:])-1]
        home = [c for c in full if topology[str(c)] == topology[str(cpu)]]
        snapshots = [s["vms"][slot]["vcpu"] for s in samples]
        tid = snapshots[0]["tid"]
        require(tid > 0 and tid not in tids, "invalid vCPU identity")
        tids.add(tid)
        require(boot["adaptive_cpu"] is True and
                boot["placement"] == dict(tid=tid, cpu=cpu, allowed=full, siblings=home),
                "bad initial placement")
        builds = [x for x in lines(path/f"{slot}.jsonl") if x["step"]["tool"] == "build"]
        measured = {x["result"]["id"]:x["result"]["elapsed_us"] for x in builds}
        events = lines(path/f"{slot}-policy.jsonl")
        counts, switches = replay(events, measured, isolate=isolate, classify=classify)
        by_id = {e["action"]["id"]:e["cpu"] for e in events if e.get("cpu")}
        late = [by_id[b["result"]["id"]] for b in builds if b["latency_ms"] > BUDGET]
        counts.update(late_wide=sum(x["was_wide"] for x in late),
                      late_high_wait=sum(x["wait_ns"] >= 4000000 for x in late),
                      late_guest=sum(x["elapsed_us"]/1000 > BUDGET for x in late))
        check_masks(snapshots, tid, home, full, switches)
        for a,b in zip(snapshots, snapshots[1:]):
            require(all(b[k] >= a[k] >= 0 for k in ("runtime_ns","wait_ns","migrations","slices")),
                    "vCPU counter regression")
        for k,v in counts.items():
            totals[k] = totals.get(k,0) + v
    return dict(**totals, **deltas(samples[0], samples[-1]))


def inspect_trial(root, n, spec, meta, seen):
    path = root/spec["name"]
    label = spec["label"]
    cycles = CYCLES[str(n)]
    row, builds = inspect(path, n, meta["seed"], ARMS[label], cycles, seen)
    row.update(**spec, **audit(path, label, validate(meta)))
    boots, samples = load(path/"boots.json"), lines(path/"samples.jsonl")
    if label == "m9":
        row.update(adaptive(path, meta["topology"], boots, samples))
    else:
        require(all("adaptive_cpu" not in b for b in boots.values()), "unexpected control executable")
        row.update(scheduling(meta["topology"], label, boots, samples, siblings=label=="m8"))
    times = [b["latency_ms"] for b in builds]
    row.update(over_budget=sum(t>BUDGET for t in times), density_pass=row["p99_ms"]<=BUDGET)
    return row, times


def paired(n, number, group):
    require(set(group) == set(ARMS) and len({r["builds"] for r in group.values()}) == 1,
            "unmatched trials")
    a, b, c = (group[k] for k in ("m9","m8","native"))
    return dict(sessions=n, round=number, builds_per_arm=a["builds"],
                m9_mib=a["mean_mib"], m8_mib=b["mean_mib"], native_mib=c["mean_mib"],
                saved_mib=c["mean_mib"]-a["mean_mib"],
                saved_pct=100*(1-a["mean_mib"]/c["mean_mib"]),
                m8_saved_pct=100*(1-b["mean_mib"]/c["mean_mib"]),
                m9_minus_m8_mib=a["mean_mib"]-b["mean_mib"],
                m9_p99_ms=a["p99_ms"], m8_p99_ms=b["p99_ms"], native_p99_ms=c["p99_ms"],
                p99_vs_m8_pct=100*(a["p99_ms"]/b["p99_ms"]-1),
                p99_vs_native_pct=100*(a["p99_ms"]/c["p99_ms"]-1),
                faster_than_m8=a["p99_ms"]<b["p99_ms"],
                latency_ok=a["p99_ms"]<=1.10*c["p99_ms"])


def aggregate(n, label, rows, times):
    require(sorted(r["round"] for r in rows) == [1,2,3] and
            sorted(r["position"] for r in rows) == [1,2,3], "unbalanced rounds")
    require(len(times) == sum(r["builds"] for r in rows), "incomplete pool")
    p99 = [r["p99_ms"] for r in rows]
    return dict(sessions=n, label=label, builds=len(times),
                mean_mib=mean(r["mean_mib"] for r in rows),
                median_p99_ms=median(p99), min_p99_ms=min(p99), max_p99_ms=max(p99),
                pooled_p99_ms=metrics.quantile(times,.99),
                over_budget=sum(t > BUDGET for t in times), passes=sum(t<=BUDGET for t in p99),
                consistent=max(p99)<=BUDGET, migrations=sum(r["migrations"] for r in rows),
                wait_ms=sum(r["runnable_wait_ms"] for r in rows),
                **{k:sum(r[k] for r in rows) for k in ("warm_widen", "wide_builds", "acute", "sustained", "recovered",
                                                      "late_wide", "late_high_wait", "late_guest")
                   if label == "m9"})


def level_comparison(n, summary, paired_rows):
    rows = {r["label"]:r for r in summary if r["sessions"]==n}
    pairs = [r for r in paired_rows if r["sessions"]==n]
    require(len(pairs)==3 and set(rows)==set(ARMS), "missing balanced level")
    a,b,c = (rows[k] for k in ("m9","m8","native"))
    return dict(sessions=n, mean_saved_mib=c["mean_mib"]-a["mean_mib"],
                saved_pct=100*(1-a["mean_mib"]/c["mean_mib"]),
                m8_saved_pct=100*(1-b["mean_mib"]/c["mean_mib"]),
                m9_minus_m8_mib=a["mean_mib"]-b["mean_mib"],
                m9_lower_memory_rounds=sum(r["m9_minus_m8_mib"]<0 for r in pairs),
                m9_faster_rounds=sum(r["faster_than_m8"] for r in pairs),
                within_native_rounds=sum(r["latency_ok"] for r in pairs),
                median_paired_p99_vs_m8_pct=median(r["p99_vs_m8_pct"] for r in pairs),
                median_paired_p99_vs_native_pct=median(r["p99_vs_native_pct"] for r in pairs))


def failed_attempt(folder, spec, n):
    path = folder/spec["name"]
    require(not (path/"complete").exists(), "conflicting completion flags")
    return dict(**spec, sessions=n, block=folder.name,
                error=load(path/"failure.json")["error"])


def initial_block(folder, meta, failures):
    # The pilot ran one service for the level. The watchdog stopped it at
    # the first warmup of round two. Only the service boundary changed.
    prior = load(folder/"manifest.json")
    sources = dict(meta["sources"])
    sources["m9/run.py"] = "f244a32bcd8393fb1ed9a1290a863d8caa3ec77c276b78f47a5bc4d2827fdc5d"
    require(prior == dict(meta, sources=sources), "pilot metadata mismatch")
    require(lines(folder/"order-8.jsonl") == plan(8)[:4], "unexpected pilot sequence")
    failures.append(failed_attempt(folder,plan(8)[3],8))
    return folder


def block(root, n, number, failures):
    expected = [spec for spec in plan(n) if spec["round"] == number]
    prefix = f"n{n}-r{number}-a"
    attempts = list(root.glob(prefix+"*"))
    for i in range(1, len(attempts)+1):
        folder = root/f"{prefix}{i}"
        order = lines(folder/"order.jsonl")
        require(order and order == expected[:len(order)], "incorrect execution order")
        if (folder/"failed").exists():
            require(not (folder/"complete").exists() and
                    (folder/"failed").read_text().strip() == order[-1]["name"],
                    "inconsistent failure marker")
            failures.append(failed_attempt(folder,order[-1],n))
            continue
        require(i == len(attempts) and order == expected and (folder/"complete").is_file(),
                "incomplete or duplicated block")
        return folder
    raise ValueError(f"no complete block for {n} sessions, round {number}")


def read(root, levels=LEVELS, initial=None):
    meta = load(root/"manifest.json")
    validate(meta)
    seen, trials, failures, comparisons, summary = set(), [], [], [], []
    for n in levels:
        groups = {i:{} for i in (1,2,3)}
        times = {label:[] for label in ARMS}
        for number, group in groups.items():
            if initial and n == 8 and number == 1:
                require(not list(root.glob("n8-r1-a*")), "cannot replace an existing round")
                folder = initial_block(initial,meta,failures)
            else:
                folder = block(root,n,number,failures)
            for spec in plan(n):
                if spec["round"] != number:
                    continue
                row, latencies = inspect_trial(folder,n,spec,meta,seen)
                row["block"] = folder.name
                group[spec["label"]] = row
                times[spec["label"]].extend(latencies)
                trials.append(row)
            comparisons.append(paired(n,number,group))
        for label in ARMS:
            summary.append(aggregate(n,label,[g[label] for g in groups.values()],times[label]))
    old = load(BENCH/"results/m8-siblings-manifest.json")
    original = all(old[k] == meta[k] for k in ("image","firecracker","jailer","fixture"))
    return dict(meta=meta, trials=trials, comparisons=comparisons, summary=summary, failures=failures,
                levels=[level_comparison(n,summary,comparisons) for n in levels],
                budget=BUDGET, original_guest=original, original_m8=old["cli"]==meta["binaries"]["m8"],
                original_native=old["m7_cli"]==meta["binaries"]["native"])


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("root", type=Path)
    parser.add_argument("--levels", type=int, nargs="+", choices=LEVELS, default=LEVELS)
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--initial", type=Path, help="Include the archived M9 pilot first block")
    args = parser.parse_args()
    data = read(args.root, args.levels, args.initial)
    args.out.mkdir(exist_ok=True, parents=True)
    for key in ("trials","comparisons","summary","levels"):
        write_csv(args.out/f"{key}.csv",data[key])
    (args.out/"summary.json").write_text(json.dumps(data,indent=2)+"\n",encoding="utf8")
    template = Path(__file__).with_name("report.html").read_text(encoding="utf8")
    report = template.replace("__DATA__", json.dumps(data).replace("<", r"\u003c"))
    (args.out/"report.html").write_text(report, encoding="utf8")
    print((args.out/"summary.csv").read_text())
    if data["failures"]:
        write_csv(args.out/"failures.csv",data["failures"])
        print(f"Retained {len(data['failures'])} failed attempts in failures.csv")


if __name__ == "__main__":
    main()
