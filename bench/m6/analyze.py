"""Compare matched M6 runs to fresh reporting and the checked-in M5 screen."""
import argparse
import csv
import json
from pathlib import Path
import sys

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from m5.analyze import inspect, lines, load, require, write_csv
from m6.run import BENCH, LEVELS, LIMIT, SOURCES, digest, settings


def baseline():
    with (BENCH/"results/m5-wsl.csv").open(encoding="utf8") as f:
        rows = list(csv.DictReader(f))
    require(len(rows) == 9 and all(r["seed"] == "5" for r in rows), "wrong M5 screen")
    return {(int(r["sessions"]), r["arm"]):
            {k: float(r[k]) for k in ("mean_mib", "p99_ms", "idle_mib")} for r in rows}


def compare(n, native, pulse, old):
    ref, prev = old[n, "B"], old[n, "F"]
    budget = old[8, "B"]["p99_ms"] * 1.10
    ratio = pulse["p99_ms"]/native["p99_ms"]
    saved = 1 - pulse["mean_mib"]/native["mean_mib"]
    target = 1 - prev["mean_mib"]/ref["mean_mib"]
    return dict(sessions=n, builds_per_arm=pulse["builds"], m5_mib=prev["mean_mib"],
                native_mib=native["mean_mib"], pulse_mib=pulse["mean_mib"],
                m5_saved_pct=target*100, saved_pct=saved*100,
                saved_mib=native["mean_mib"]-pulse["mean_mib"],
                m5_p99_ms=prev["p99_ms"], native_p99_ms=native["p99_ms"],
                pulse_p99_ms=pulse["p99_ms"], p99_delta_pct=100*(ratio-1),
                p99_limit_ms=native["p99_ms"]*1.10, density_budget_ms=budget,
                native_pass=native["p99_ms"]<=budget, m5_pass=prev["p99_ms"]<=budget,
                pulse_pass=pulse["p99_ms"]<=budget, latency_ok=ratio<=1.10,
                memory_ok=saved>=target and pulse["mean_mib"]<=prev["mean_mib"])


def check_manifest(meta, arm):
    sources = {p: digest(BENCH/p) for p in SOURCES}
    # The first screen predates the additional Q preset. Its B and P paths
    # ran the same executable with the same explicit settings.
    if "selected" not in meta:
        require(arm in ("B", "P") and meta["cycles"] == 2, "missing Q preset")
        sources["m6/run.py"] = "aba4caa998dc31b5a0a5dc3fa054e13ac6adf9d2cf656f745ec8988219eea53c"
        sources["m3/arms.py"] = "89bc02bf087ef33901b4f82ed71a650d2a024a0ecaacaa9cac4c922f88bb7c7e"
    else:
        require(meta["selected"] == settings("Q"), "wrong Q limits")
        # The original Q screen was locked to two cycles before --cycles was added.
        first_q = "0bf4371531942ecf35173c1584cdad2e8b901eed2b273ed641deeb98588327af"
        if meta["cycles"] == 2 and meta["sources"]["m6/run.py"] == first_q:
            sources["m6/run.py"] = first_q
    require(meta["schema"] == 6 and meta["pulse"] == settings("P") and
            meta["sources"] == sources, "M6 config drift")
    original = load(BENCH/"results/m5-manifest.json")
    require(meta["cycles"] in (2,8), "wrong number of cycles")
    for key in ("limit_mib", "interval_ms", "image", "fixture", "firecracker", "jailer"):
        require(meta[key] == original[key], f"different M5 {key}")
    for source in ("m5/run.py", "m3/run.py", "m2/run.py", "mvp.toml"):
        require(meta["sources"][source] == original["sources"][source], "workload drift")
    return [k for k in ("cpu", "cpus", "kernel", "thp", "python") if meta[k]!=original[k]]


def report_attempt(root, native_root, n, seed):
    original = root/f"n{n}-s{seed}-B"
    if root.resolve() == native_root.resolve() or not original.exists():
        return None
    require((original/"failure.json").is_file() and not (original/"complete").exists(),
            "cannot replace an existing native observation")
    return dict(sessions=n, seed=seed, arm="B", error=load(original/"failure.json")["error"])


def read(root, seed, levels, candidate, native_root):
    meta = load(root/"manifest.json")
    changes = check_manifest(meta, candidate)
    reference = load(native_root/"manifest.json")
    check_manifest(reference, "B")
    def identity(m):
        return {k:v for k,v in m.items() if k not in ("sources","selected")}
    require(identity(meta) == identity(reference), "native run used a different host or binary")
    old = baseline()
    seen, records, comparisons, failures = set(), [], [], []
    for n in levels:
        failed = report_attempt(root, native_root, n, seed)
        if failed:
            failures.append(failed)
        group = {}
        for arm in ("B", candidate):
            directory = native_root if arm=="B" else root
            path = directory/f"n{n}-s{seed}-{arm}"
            row, _ = inspect(path, n, seed, arm, meta["cycles"], seen)
            zeros = [e for i in range(1, n+1)
                     for e in lines(path/f"m{i}-policy.jsonl") if e["event"]=="zero"]
            row["early"] = sum(e["reason"]=="settled" for e in zeros)
            row["on_arrival"] = sum(e["reason"]=="arrival" for e in zeros)
            require(row["early"] == row["settled"], "missing early restoration")
            group[arm] = row
            records.append(row)
        result = compare(n, group["B"], group[candidate], old)
        result["native_failures"] = int(bool(failed))
        if failed:
            result["native_pass"] = False
        comparisons.append(result)
    return dict(seed=seed, preset=settings(candidate), limit_mib=LIMIT, cycles=meta["cycles"],
                host_changes=changes, trials=records,
                comparison=comparisons, failures=failures)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("root", type=Path)
    parser.add_argument("--out", type=Path)
    parser.add_argument("--native-root", type=Path, help="reuse matching native controls")
    parser.add_argument("--candidate", choices=("P","Q"), default="Q")
    parser.add_argument("--levels", nargs="+", type=int, default=LEVELS, choices=LEVELS)
    parser.add_argument("--seed", type=int, default=5, choices=(5,17))
    args = parser.parse_args()
    require(len(set(args.levels))==len(args.levels), "duplicate sessions")
    result = read(args.root, args.seed, sorted(args.levels), args.candidate,
                  args.native_root or args.root)
    dest = args.out or args.root
    dest.mkdir(parents=True, exist_ok=True)
    write_csv(dest/"trials.csv", result["trials"])
    write_csv(dest/"comparison.csv", result["comparison"])
    payload = json.dumps(result, indent=2, allow_nan=False)
    (dest/"density.json").write_text(payload+"\n", encoding="utf8")
    template = Path(__file__).with_name("report.html").read_text(encoding="utf8")
    (dest/"report.html").write_text(template.replace("__DATA__", payload.replace("<","\\u003c")),
                                    encoding="utf8")
    for key in ("memory_ok", "latency_ok", "pulse_pass"):
        print(key, [r["sessions"] for r in result["comparison"] if r[key]])


if __name__ == "__main__":
    main()
