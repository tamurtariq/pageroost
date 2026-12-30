"""Validate matched PageRoost trials and attribute time within the same builds."""
import argparse
import json
from pathlib import Path
from statistics import mean, median
import sys

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from m5.analyze import inspect, lines, load, metrics, require, write_csv
from m7.analyze import audit
from m8.analyze import scheduling
from m9.analyze import adaptive, BUDGET
from m10.run import ARMS, BENCH, CYCLES, LEVELS, LIMIT, SEEDS, SOURCES, digest, plan, settings


def validate(meta):
    require(meta["schema"] == 10 and meta["limit_mib"] == LIMIT and
            meta["interval_ms"] == 250 and meta["seed"] in SEEDS and
            meta["cycles"] == CYCLES and meta["arms"] == ARMS and
            meta["selected"] == settings("Q"), "unexpected M10 configuration")
    require(meta["sources"] == {p: digest(BENCH/p) for p in SOURCES}, "runner drift")
    require(meta["orders"] == {str(n): plan(n) for n in LEVELS}, "order drift")
    require(set(meta["binaries"]) == set(ARMS) and len(set(meta["binaries"].values())) == 4,
            "missing independent controls")
    hashes = {name: value for value, name in
              (line.split() for line in meta["image"].splitlines())}
    return hashes["image-id"]


def counters(row, keys):
    require(isinstance(row, dict) and all(type(row.get(k)) is int and row[k] >= 0 for k in keys),
            "missing or negative profile counters")


def decode(profile, command):
    cold = command is None
    require(profile["cold"] is cold, "incorrect cold build flag")
    counters(profile, ["elapsed_us", "id"])
    if cold:
        require(profile["id"] == 2, "missing cold build")
    else:
        result = command["result"]
        require(all(profile[k] == result[k] for k in ("id", "elapsed_us")), "profile mismatch")
    phases = profile["phases"]
    expected = ["Gcc", "Gcc", "Link"] if cold else ["Gcc", "Link"]
    require(phases and [x["phase"] for x in phases] == expected, "wrong compiler sequence")
    for phase in phases:
        counters(phase, ["elapsed_us", "user_us", "system_us", "minor", "major"])
        require(phase["elapsed_us"] > 0, "empty phase")
    gcc = sum(p["elapsed_us"] for p in phases[:-1])
    link = phases[-1]["elapsed_us"]
    other = profile["elapsed_us"] - gcc - link
    require(other >= 0, "compiler phases exceed guest wall time")
    row = dict(id=profile["id"], cold=cold, guest_ms=profile["elapsed_us"]/1000,
               gcc_ms=gcc/1000, link_ms=link/1000, guest_other_ms=other/1000,
               user_ms=sum(p["user_us"] for p in phases)/1000,
               system_ms=sum(p["system_us"] for p in phases)/1000,
               minor=sum(p["minor"] for p in phases), major=sum(p["major"] for p in phases))
    for disk in ("root","work"):
        data = profile[disk]
        counters(data, ["reads", "writes", "sectors_read", "sectors_written"])
        row.update({disk+"_read_kib": data["sectors_read"]/2,
                    disk+"_write_kib": data["sectors_written"]/2,
                    disk+"_reads": data["reads"], disk+"_writes": data["writes"]})
    if not cold:
        row.update(at_ms=command["step"]["at_ms"], latency_ms=command["latency_ms"], wake_ms=command["wake_ms"],
                   after_wait=command["after_wait"],
                   outside_ms=command["latency_ms"]-row["guest_ms"])
    return row


def join(path, slot, boot, label):
    raw = load(path/f"{slot}-profiles.json")
    require(raw["boot_id"] == boot["guest"]["boot_id"], "stale profile")
    commands = [c for c in lines(path/f"{slot}.jsonl") if c["step"]["tool"] == "build"]
    rows = [decode(p, c) for p,c in zip(raw["builds"], [None, *commands], strict=True)]
    if label in ("m9", "m10", "m11"):
        events = [e for e in lines(path/f"{slot}-policy.jsonl") if e.get("cpu")]
        for row, event in zip(rows, events, strict=True):
            cpu = event["cpu"]
            require(event["action"]["id"] == row["id"] and
                    cpu["elapsed_us"]/1000 == row["guest_ms"], "scheduler profile mismatch")
            row.update(wide=cpu["was_wide"], wait_ms=cpu["wait_ns"]/1e6, reason=cpu["reason"])
    return [dict(slot=slot, ordinal=i, **r) for i,r in enumerate(rows)]


def cohorts(n, label, builds):
    """Keep each concurrent group intact, including its slowest guest."""
    for i in range(1, CYCLES[str(n)]*8+1):
        group = [r for r in builds if r["ordinal"] == i]
        require(len({r["slot"] for r in group}) == len(group) == n, "missing cohort member")
        slow = max(group, key=lambda r:r["latency_ms"])
        yield dict(sessions=n, label=label, ordinal=i, cycle=1+(i-1)//8,
                   first_ms=min(r["at_ms"] for r in group), last_ms=max(r["at_ms"] for r in group),
                   min_ms=min(r["latency_ms"] for r in group),
                   median_ms=median(r["latency_ms"] for r in group),
                   max_ms=slow["latency_ms"], slow_slot=slow["slot"],
                   major_builds=sum(r["major"]>0 for r in group),
                   read_builds=sum(r["root_reads"]+r["work_reads"]>0 for r in group),
                   mean_cpu_ms=mean(r["user_ms"]+r["system_ms"] for r in group))


def breakdown(n, label, builds):
    cold = [r for r in builds if r["cold"]]
    warm = [r for r in builds if not r["cold"]]
    tail = metrics.quantile([r["latency_ms"] for r in warm], .99)
    for group, rows in [
        ("cold", cold), ("incremental", warm),
        ("wake", [r for r in warm if r["after_wait"]]),
        ("steady", [r for r in warm if not r["after_wait"]]),
        ("tail", [r for r in warm if r["latency_ms"] >= tail]),
    ]:
        keys = ["guest_ms", "gcc_ms", "link_ms", "guest_other_ms", "user_ms", "system_ms",
                "minor", "major", "root_read_kib", "work_read_kib", "work_write_kib"]
        if group != "cold":
            keys.extend(["latency_ms","outside_ms","wake_ms"])
        if label in ("m10","m9"):
            keys.append("wait_ms")
        yield dict(sessions=n, label=label, group=group, builds=len(rows),
                   major_builds=sum(r["major"] > 0 for r in rows),
                   read_builds=sum(r["root_reads"] + r["work_reads"] > 0 for r in rows),
                   median_guest_ms=median(r["guest_ms"] for r in rows),
                   **{"mean_"+k:mean(r[k] for r in rows) for k in keys})


def trial(folder, n, spec, meta, image, seen):
    path, label = folder/spec["name"], spec["label"]
    row, _ = inspect(path, n, meta["seed"], ARMS[label], CYCLES[str(n)], seen)
    row.update(**spec, **audit(path, label, image))
    boots, samples = load(path/"boots.json"), lines(path/"samples.jsonl")
    isolate = label == "m10"
    require(all(b.get("isolate_cold_start", False) is isolate for b in boots.values()),
            "incorrect isolation setting")
    if label in ("m10","m9"):
        row.update(adaptive(path, meta["topology"], boots, samples, isolate=isolate))
    else:
        require(all("adaptive_cpu" not in b for b in boots.values()), "unexpected control")
        row.update(scheduling(meta["topology"], label, boots, samples, siblings=label=="m8"))
    builds = [dict(sessions=n, label=label, **r) for slot,boot in boots.items()
              for r in join(path, slot, boot, label)]
    require(len(builds) == n + row["builds"], "incomplete build profiles")
    return row, builds


def block(root, n, failures):
    expected = plan(n)
    attempts = list(root.glob(f"n{n}-a*"))
    for i in range(1, len(attempts)+1):
        folder = root/f"n{n}-a{i}"
        order = lines(folder/"order.jsonl")
        require(order and order == expected[:len(order)], "unexpected run order")
        if (folder/"failed").is_file():
            name = order[-1]["name"]
            require((folder/"failed").read_text().strip() == name and
                    not (folder/"complete").exists() and not (folder/name/"complete").exists(),
                    "inconsistent failure record")
            failures.append(dict(block=folder.name, name=name, **load(folder/name/"failure.json")))
            continue
        require(i == len(attempts) and order == expected and (folder/"complete").is_file(),
                "duplicate or incomplete block")
        return folder
    raise ValueError(f"no complete block with {n} sessions")


def compare(n, group):
    require(set(group) == set(ARMS) and len({r["builds"] for r in group.values()}) == 1,
            "unmatched builds")
    a = group["m10"]
    for label, b in group.items():
        if label == "m10":
            continue
        yield dict(sessions=n, control=label, builds_per_arm=a["builds"],
                   saved_mib=b["mean_mib"]-a["mean_mib"],
                   saved_pct=100*(1-a["mean_mib"]/b["mean_mib"]),
                   m10_p99_ms=a["p99_ms"], control_p99_ms=b["p99_ms"],
                   p99_delta_pct=100*(a["p99_ms"]/b["p99_ms"]-1))


def read(root, levels):
    meta = load(root/"manifest.json")
    image = validate(meta)
    old = load(BENCH/"results/m9-balanced-manifest.json")
    original = {k:v == meta["binaries"][k] for k,v in old["binaries"].items()}
    seen, trials, comparisons, profiles, builds, failures, waves = set(), [], [], [], [], [], []
    for n in levels:
        folder = block(root, n, failures)
        group = {}
        for spec in plan(n):
            label = spec["label"]
            row, records = trial(folder, n, spec, meta, image, seen)
            group[label] = row
            trials.append(row)
            builds.extend(records)
            profiles.extend(breakdown(n, label, records))
            waves.extend(cohorts(n, label, records))
        comparisons.extend(compare(n, group))
    return dict(meta=meta, original_controls=original, budget=BUDGET, trials=trials,
                comparisons=comparisons, profiles=profiles, cohorts=waves, failures=failures), builds


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("root", type=Path)
    parser.add_argument("--levels", type=int, nargs="+", choices=LEVELS, default=LEVELS)
    parser.add_argument("--out", type=Path, required=True)
    args = parser.parse_args()
    data, builds = read(args.root, args.levels)
    args.out.mkdir(exist_ok=True, parents=True)
    for key in ("trials","comparisons","profiles","cohorts","failures"):
        write_csv(args.out/f"{key}.csv", data[key])
    write_csv(args.out/"builds.csv", builds)
    (args.out/"summary.json").write_text(json.dumps(data,indent=2)+"\n",encoding="utf8")
    template = Path(__file__).with_name("report.html").read_text(encoding="utf8")
    report = template.replace("__DATA__", json.dumps(data).replace("<", r"\u003c"))
    (args.out/"report.html").write_text(report, encoding="utf8")
    print((args.out/"comparisons.csv").read_text())


if __name__ == "__main__":
    main()
