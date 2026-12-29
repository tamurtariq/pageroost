"""Audit M8 schedules and vCPU samples before comparing complete fleets."""
import argparse
import csv
import json
from pathlib import Path
import sys

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from m5.analyze import inspect, lines, load, metrics, require, write_csv
from m6.analyze import baseline
from m7.analyze import audit
from m8.run import ARMS, BENCH, CYCLES, LEVELS, LIMIT, SEEDS, SOURCES, digest, settings


def validate(meta):
    require(meta["schema"] == 8 and meta["limit_mib"] == LIMIT and
            meta["interval_ms"] == 250 and meta["seed"] in SEEDS and
            meta["cycles"] == CYCLES and meta["arms"] == ARMS and
            meta["selected"] == settings("Q"), "wrong M8 configuration")
    require(meta["sources"] == {p: digest(BENCH/p) for p in SOURCES}, "runner drift")
    require(meta["cli"] != meta["m7_cli"], "missing original supervisor")
    require(meta["topology"] and all(meta["topology"].values()), "missing topology")
    hashes = {name: value for value, name in
              (line.split() for line in meta["image"].splitlines())}
    return hashes["image-id"]


def placement(topology):
    # Independently rank CPUs by number of lower-numbered allowed siblings.
    used, ranks = {}, []
    for cpu in sorted(map(int, topology)):
        core = topology[str(cpu)]
        rank = used.get(core, 0)
        ranks.append((rank, cpu))
        used[core] = rank+1
    return [cpu for rank, cpu in sorted(ranks)]


def scheduling(topology, label, boots, samples, siblings=False):
    cpus = placement(topology)
    require(len(cpus) >= len(boots), "oversubscribed placement")
    seen = set()
    keys = ("migrations", "runtime_ns", "wait_ns", "slices")
    for slot, boot in boots.items():
        snapshots = [sample["vms"][slot]["vcpu"] for sample in samples]
        tid = snapshots[0]["tid"]
        require(tid > 0 and tid not in seen, "duplicate vCPU thread")
        seen.add(tid)
        mask = sorted(cpus)
        if label == "m8":
            cpu = cpus[int(slot[1:])-1]
            expected = dict(tid=tid, cpu=cpu, allowed=mask)
            if siblings:
                mask = [c for c in mask if topology[str(c)] == topology[str(cpu)]]
                expected["siblings"] = mask
            else:
                mask = [cpu]
            require(boot.get("placement") == expected, "wrong initial CPU assignment")
        else:
            require("placement" not in boot, "unexpected control supervisor")
        previous = snapshots[0]
        for snap in snapshots:
            require(snap["tid"] == tid and snap["allowed"] == mask, "thread or affinity drift")
            require(all(snap[k] >= previous[k] >= 0 for k in keys), "scheduler counter regression")
            previous = snap
    return deltas(samples[0], samples[-1])


def deltas(first, last):
    def change(key):
        return sum(last["vms"][slot]["vcpu"][key] - vm["vcpu"][key]
                   for slot, vm in first["vms"].items())
    return dict(migrations=change("migrations"), vcpu_s=change("runtime_ns")/1e9,
                runnable_wait_ms=change("wait_ns")/1e6, slices=change("slices"))


def historical():
    with (BENCH/"results/m7-comparisons.csv").open(encoding="utf8") as f:
        return {int(row["sessions"]): float(row["native_saved_pct"]) for row in csv.DictReader(f)}


def compare(n, group, budget, target):
    row = dict(sessions=n, density_budget_ms=budget, historical_saved_pct=target)
    for label in ARMS:
        trial = group.get(label)
        row[label+"_complete"] = trial is not None
        row[label+"_density_pass"] = bool(trial and trial["p99_ms"] <= budget)
        for metric in ("mean_mib", "p99_ms", "builds"):
            row[label+"_"+metric] = trial[metric] if trial else None
    require(len({r["builds"] for r in group.values()}) <= 1, "unmatched workloads")
    if "m8" in group:
        candidate = group["m8"]
        for label in ("native", "m7"):
            if label not in group:
                continue
            ref = group[label]
            diff = ref["mean_mib"] - candidate["mean_mib"]
            row[label+"_saved_mib"] = diff
            row[label+"_saved_pct"] = 100*diff/ref["mean_mib"]
            row[label+"_p99_delta_pct"] = 100*(candidate["p99_ms"]/ref["p99_ms"]-1)
            if label == "native":
                row["relative_limit_ms"] = ref["p99_ms"] * 1.10
                row["latency_ok"] = candidate["p99_ms"] <= row["relative_limit_ms"]
                row["historical_savings_met"] = row["native_saved_pct"] >= target
            else:
                row["memory_at_or_below_m7"] = diff >= 0
                row["faster_than_m7"] = candidate["p99_ms"] < ref["p99_ms"]
    if "native" in group and "m7" in group:
        row["m7_saved_vs_native_pct"] = 100*(1-group["m7"]["mean_mib"]/group["native"]["mean_mib"])
    return row


def inspect_trial(path, n, label, meta, seen, siblings=False):
    cycles = CYCLES[str(n)]
    row, builds = inspect(path, n, meta["seed"], ARMS[label], cycles, seen)
    row.update(label=label, cycles=cycles, **audit(path, label, validate(meta)))
    budget = baseline()[8,"B"]["p99_ms"] * 1.10
    slow = [b for b in builds if b["latency_ms"] > budget]
    row.update(over_budget=len(slow), wakes_over_budget=sum(b["after_wait"] for b in slow),
               guest_over_budget=sum(b["result"]["elapsed_us"]/1000 > budget for b in slow))
    samples = lines(path/"samples.jsonl")
    row.update(scheduling(meta["topology"], label, load(path/"boots.json"), samples, siblings))
    windows = []
    for i in range(cycles):
        times = [b["latency_ms"] for b in builds if b["step"]["at_ms"]//20000 == i]
        require(len(times) == 8*n, "missing scheduled builds")
        windows.append(dict(sessions=n, label=label, cycle=i+1, builds=len(times),
                            mean_mib=metrics.weighted(samples, "charge", 20*i, 20*i+20)/2**20,
                            p50_ms=metrics.quantile(times, .5), max_ms=max(times),
                            over_budget=sum(t > budget for t in times),
                            **deltas(samples[i*80], samples[(i+1)*80])))
    return row, windows


def read(root, levels=LEVELS, seen=None):
    meta = load(root/"manifest.json")
    validate(meta)
    budget = baseline()[8,"B"]["p99_ms"] * 1.10
    targets = historical()
    seen = set() if seen is None else seen
    trials, comparisons, failures, windows = [], [], [], []
    for n in levels:
        group = {}
        for label in ARMS:
            path = root/f"n{n}-s{meta['seed']}-{label}"
            if (path/"failure.json").exists():
                require(not (path/"complete").exists(), "conflicting completion flags")
                failures.append(dict(sessions=n, label=label, error=load(path/"failure.json")["error"]))
                continue
            row, history = inspect_trial(path, n, label, meta, seen)
            group[label] = row
            trials.append(row)
            windows.extend(history)
        comparisons.append(compare(n, group, budget, targets[n]))
    original = load(BENCH/"results/m7-manifest.json")
    matched = all(original[k] == meta[k] for k in ("firecracker", "jailer", "image", "fixture"))
    return dict(meta=meta, trials=trials, comparisons=comparisons, failures=failures, windows=windows,
                same_guest_as_m7=matched, same_binary_as_m7=original["cli"] == meta["m7_cli"],
                checks=[])


def followups(data, seen, reverse, siblings):
    # Keep independent repeats separate. Do not reuse an earlier control to
    # compute a new paired improvement for the candidate-only experiment.
    if reverse:
        other = read(reverse, [8], seen)
        require(other["meta"] == data["meta"], "reverse run configuration drift")
        data["checks"].extend(dict(run="reverse", **r) for r in other["trials"])
        data["failures"].extend(dict(run="reverse", **r) for r in other["failures"])
    if siblings:
        meta = load(siblings/"manifest.json")
        validate(meta)
        require(meta == dict(data["meta"], cli=meta["cli"]), "sibling run configuration drift")
        data["sibling_cli"] = meta["cli"]
        for n in (6, 8):
            path = siblings/f"n{n}-s{meta['seed']}-m8"
            row, _ = inspect_trial(path, n, "m8", meta, seen, siblings=True)
            data["checks"].append(dict(run="siblings", **row))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("root", type=Path)
    parser.add_argument("--levels", type=int, nargs="+", choices=LEVELS, default=LEVELS)
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--reverse", type=Path, help="Separate eight-session reverse order run")
    parser.add_argument("--siblings", type=Path, help="Separate 6 and 8 session M8 core mask trials")
    args = parser.parse_args()
    seen = set()
    data = read(args.root, args.levels, seen)
    followups(data, seen, args.reverse, args.siblings)
    args.out.mkdir(exist_ok=True, parents=True)
    for key in ("trials", "comparisons", "windows"):
        write_csv(args.out/f"{key}.csv", data[key])
    if data["checks"]:
        write_csv(args.out/"checks.csv", data["checks"])
    (args.out/"summary.json").write_text(json.dumps(data, indent=2)+"\n", encoding="utf8")
    template = Path(__file__).with_name("report.html").read_text(encoding="utf8")
    report = template.replace("__DATA__", json.dumps(data).replace("<", r"\u003c"))
    (args.out/"report.html").write_text(report, encoding="utf8")
    print((args.out/"comparisons.csv").read_text())
    if data["failures"]:
        raise SystemExit(f"Incomplete comparison: {data['failures']}")


if __name__ == "__main__":
    main()
