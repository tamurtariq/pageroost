"""Validate matched M7 evidence. Failed fleets never contribute partial timings."""
import argparse
from collections import Counter
import hashlib
import json
from pathlib import Path
import sys

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from m5.analyze import inspect, lines, load, metrics, require, write_csv
from m6.analyze import baseline
from m7.run import ARMS, BENCH, LEVELS, LIMIT, SEEDS, SOURCES, digest, settings


def validate(meta):
    require(meta["schema"] == 7 and meta["limit_mib"] == LIMIT and
            meta["interval_ms"] == 250 and meta["seed"] in SEEDS and
            meta["cycles"] == {"4": 4, "6": 4, "8": 8} and
            meta["arms"] == ARMS and meta["selected"] == settings("Q"),
            "wrong M7 configuration")
    require(meta["sources"] == {p: digest(BENCH/p) for p in SOURCES}, "runner drift")
    require(meta["m6_cli"] != meta["cli"], "missing independent M6 control")
    hashes = {name: value for value, name in
              (line.split() for line in meta["image"].splitlines())}
    return hashes["image-id"]


def transport(events, persistent):
    """Count successful actor bridges. Excludes lifecycle, API and observer calls."""
    gen = 0
    pending = False
    counts = Counter(probes=0, commands=0, probe_retries=0, connect_retries=0,
                     streams=0, reconnects=0)
    for entry in events:
        kind = entry["event"]
        require(kind != "quarantine", "quarantined supervisor")
        if kind == "retry" and entry["source"] in ("probe", "connect"):
            source = entry["source"]
            require(not persistent or source == "probe", "persistent job retry")
            counts[source + "_retries"] += 1
            pending = source == "probe"
        if kind not in ("probe", "command"):
            continue
        counts[kind+"s"] += 1
        require(kind == "probe" or (counts["probes"] and not pending), "job without probe")
        current = entry.get("session")
        if persistent:
            require(type(current) is int, "missing stream identity")
            if not gen or pending:
                require(kind == "probe" and current == gen+1, "missing fresh handshake")
                gen = current
            require(current == gen, "unexplained session change")
        else:
            require(current is None, "M6 unexpectedly reused a stream")
        pending = False
    require(counts["probes"] and counts["commands"] and not pending, "incomplete channel")
    counts["streams"] = gen if persistent else counts["probes"] + counts["commands"]
    counts["reconnects"] = max(0, gen-1)
    return counts


def audit(path, label, image_hash):
    total = Counter()
    for slot, boot in load(path/"boots.json").items():
        persistent = label != "m6"
        if persistent:
            require(boot.get("persistent_vsock") is True, "missing persistent mode")
        else:
            require("persistent_vsock" not in boot, "unexpected M6 receipt")
        identity = (boot["guest"]["image"] + "\n").encode()
        require(hashlib.sha256(identity).hexdigest() == image_hash, "unexpected PID 1")
        total.update(transport(lines(path/f"{slot}-policy.jsonl"), persistent))
    return dict(total)


def compare(n, group, budget):
    row = {"sessions": n, "density_budget_ms": budget}
    for label in ARMS:
        trial = group.get(label)
        row[label+"_complete"] = trial is not None
        row[label+"_density_pass"] = bool(trial and trial["p99_ms"] <= budget)
        for metric in ("mean_mib", "p99_ms", "builds"):
            row[label+"_"+metric] = trial[metric] if trial else None
    if "m7" in group:
        candidate = group["m7"]
        for label in ("native", "m6"):
            if label not in group:
                continue
            ref = group[label]
            require(ref["builds"] == candidate["builds"], "unmatched workloads")
            diff = ref["mean_mib"] - candidate["mean_mib"]
            row[label+"_saved_mib"] = diff
            row[label+"_saved_pct"] = 100*diff/ref["mean_mib"]
            row[label+"_p99_delta_pct"] = 100*(candidate["p99_ms"]/ref["p99_ms"]-1)
            if label == "native":
                row["relative_limit_ms"] = ref["p99_ms"] * 1.1
                row["latency_ok"] = candidate["p99_ms"] <= row["relative_limit_ms"]
            else:
                row["memory_at_or_below_m6"] = diff >= 0
    if "native" in group and "m6" in group:
        row["m6_saved_vs_native_pct"] = 100*(1-group["m6"]["mean_mib"]/group["native"]["mean_mib"])
    return row


def read(root, levels=LEVELS):
    meta = load(root/"manifest.json")
    image = validate(meta)
    budget = baseline()[8, "B"]["p99_ms"] * 1.10
    seed = meta["seed"]
    seen, trials, comparisons, failures, windows = set(), [], [], [], []
    for n in levels:
        group = {}
        cycles = meta["cycles"][str(n)]
        for label, policy in ARMS.items():
            path = root/f"n{n}-s{seed}-{label}"
            if (path/"failure.json").exists():
                require(not (path/"complete").exists(), "conflicting completion flags")
                failures.append(dict(sessions=n, label=label, error=load(path/"failure.json")["error"]))
                continue
            row, builds = inspect(path, n, seed, policy, cycles, seen)
            row.update(label=label, cycles=cycles, **audit(path, label, image))
            slow = [b for b in builds if b["latency_ms"] > budget]
            row.update(over_budget=len(slow),
                       wakes_over_budget=sum(b["after_wait"] for b in slow),
                       guest_over_budget=sum(b["result"]["elapsed_us"]/1000 > budget for b in slow))
            samples = lines(path/"samples.jsonl")
            for i in range(cycles):
                times = [b["latency_ms"] for b in builds if b["step"]["at_ms"]//20000 == i]
                require(len(times) == 8*n, "missing scheduled builds")
                windows.append(dict(sessions=n, label=label, cycle=i+1, builds=len(times),
                                    mean_mib=metrics.weighted(samples, "charge", 20*i, 20*i+20)/2**20,
                                    p50_ms=metrics.quantile(times, .5), max_ms=max(times)))
            group[label] = row
            trials.append(row)
        comparisons.append(compare(n, group, budget))
    return dict(meta=meta, trials=trials, comparisons=comparisons, failures=failures, windows=windows)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("root", type=Path)
    parser.add_argument("--levels", type=int, nargs="+", choices=LEVELS, default=LEVELS)
    parser.add_argument("--out", type=Path, required=True)
    args = parser.parse_args()
    data = read(args.root, args.levels)
    args.out.mkdir(exist_ok=True, parents=True)
    for key in ("trials", "comparisons", "windows"):
        write_csv(args.out/f"{key}.csv", data[key])
    (args.out/"summary.json").write_text(json.dumps(data, indent=2)+"\n", encoding="utf8")
    template = Path(__file__).with_name("report.html").read_text(encoding="utf8")
    report = template.replace("__DATA__", json.dumps(data).replace("<", r"\u003c"))
    (args.out/"report.html").write_text(report, encoding="utf8")
    print((args.out/"comparisons.csv").read_text())
    if data["failures"]:
        raise SystemExit(f"Incomplete comparison: {data['failures']}")


if __name__ == "__main__":
    main()
