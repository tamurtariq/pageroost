"""Replay M5 from complete, matched fleet trials. Requires Python 3.11+."""
import argparse
import csv
import json
from pathlib import Path
import statistics as st
import sys

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from m3 import analyze as prior
from m3.analyze import load, lines, require, metrics
from m5.run import BENCH, LIMIT, MIB, LEVELS, PERIOD, STEP, SEEDS, digest, matrix, schedule, settings

ARMS = "ABF"


def verify_session(path, slot, arm, info, plan, seen):
    index = int(slot[1:]) - 1
    boot = info["guest"]["boot_id"]
    require(info["id"] == slot and boot and boot not in seen and
            info["cid"] == 52 + index and info["vmm_uid"] == 61123 + index,
            "slot or boot mismatch")
    seen.add(boot)
    prior.verify_machine(info, arm)
    guest = info["guest"]
    require(guest["pid"] == 1 and guest["profile"] == "offline-coding-v1"
            and guest["root_readonly"] and guest["work_writable"] and guest["memory_controller"],
            "wrong guest configuration")
    commands = lines(path / f"{slot}.jsonl")
    role = plan[1]["tool"]
    first = 5 if role == "verify" else 7
    prior.verify_commands(boot, arm, plan, commands, first)
    log = lines(path / f"{slot}-policy.jsonl")
    prior.check_limits(arm, info, log)
    counters = prior.actions(log, boot, arm, "mixed")
    heavy = () if role == "verify" else ("search", "cache" if role == "cache" else "burst")
    warm = ("edit", "build", "test", *heavy, "verify")
    expected = [("exec", i, tool, 0 if i == 5 else 500+index)
                for i, tool in enumerate(warm, 1)]
    for i, cmd in enumerate(commands):
        after = i > 0 and plan[i-1]["wait"]
        require(cmd["after_wait"] == after and
                abs(cmd["wake_ms"] - (cmd["start_ns"]/1e6 - plan[i]["at_ms"])) < .0001,
                "bad wake evidence")
        if after:
            expected.append(("wait_end", first+i-1))
        expected.append(("exec", first+i, plan[i]["tool"], plan[i]["value"]))
        if plan[i]["wait"]:
            expected.append(("wait_begin", first+i))
    expected.append(("exec", first + len(commands), "verify", plan[-1]["value"]))
    recorded = []
    for event in log:
        if event["event"] == "command":
            action = event["action"]
            if action["kind"] == "exec":
                require(event["state"] == "exited" and 0 < action["timeout_ms"] <= 10000,
                        "unsuccessful command or invalid deadline")
                recorded.append(("exec", action["id"], action["tool"], action["value"]))
            else:
                require(event["state"] == "ok", "controller rejected signal")
                recorded.append((action["kind"], action["epoch"]))
    require(recorded == expected, "controller log does not match plan")
    return counters, [c for c in commands if c["step"]["tool"] == "build"]


def validate_samples(samples, seconds, slots):
    require(len(samples) == seconds*4+1, "incomplete samples")
    for i, s in enumerate(samples):
        require(s["slot"] == i and 0 <= s["t_ns"] - i*STEP < STEP, "missed slot")
        require(set(s["vms"]) == slots and all(("pss" in v) == (i % 4 == 0)
                for v in s["vms"].values()), "missing guest observation")
        require(s["swap"] == s["events"]["oom"] == s["events"]["oom_kill"] == 0,
                "fleet OOM or swap")
        require(s["charge"] > 0 and s["free"] > 0, "invalid memory reading")


def latency(builds):
    times = [c["latency_ms"] for c in builds]
    wakes = [c["latency_ms"] for c in builds if c["after_wait"]]
    steady = [c["latency_ms"] for c in builds if not c["after_wait"]]
    return dict(builds=len(times), p50_ms=st.median(times),
                p95_ms=metrics.quantile(times, .95),
                p99_ms=metrics.quantile(times, .99), max_ms=max(times),
                wakes=len(wakes), wake_p50_ms=st.median(wakes),
                wake_p99_ms=metrics.quantile(wakes, .99),
                wake_control_p99_ms=metrics.quantile([c["wake_ms"] for c in builds if c["after_wait"]], .99),
                guest_p99_ms=metrics.quantile([c["result"]["elapsed_us"]/1000 for c in builds], .99),
                steady_p99_ms=metrics.quantile(steady, .99))


def inspect(path, n, seed, arm, cycles, seen):
    require((path/"complete").is_file() and not (path/"failure.json").exists(),
            f"failed or missing trial {path}")
    boots, plans = load(path/"boots.json"), load(path/"plans.json")
    seconds = cycles*PERIOD//1000
    require(load(path/"window.json")["seconds"] == seconds, "wrong window")
    expected = {f"m{i+1}": schedule(i, seed, cycles) for i in range(n)}
    require(plans == expected and set(boots) == set(expected), "wrong workload")
    require(len({v["vmm_pid"] for v in boots.values()}) == n, "VMM reused")
    samples = lines(path/"samples.jsonl")
    validate_samples(samples, seconds, set(boots))
    builds, counters = [], []
    for slot, plan in plans.items():
        counts, rows = verify_session(path, slot, arm, boots[slot], plan, seen)
        builds.extend(rows)
        counters.append(counts)
    def mean(key, start=0, end=seconds):
        return metrics.weighted(samples, key, start, end)/MIB
    # Last common second before any scheduled wake, across the entire fleet.
    idle = st.mean(mean("charge", t+11, t+12) for t in range(0, seconds, PERIOD//1000))
    pss = st.mean(sum(v["pss"] for v in s["vms"].values()) for s in samples[:-1:4])
    totals = {k: sum(c[k] for c in counters)
              for k in ("inflations", "settled", "aborts", "retries", "refaults")}
    row = dict(sessions=n, seed=seed, arm=arm, **latency(builds),
               mean_mib=mean("charge"), idle_mib=idle,
               peak_mib=max(s["charge"] for s in samples)/MIB,
               anon_mib=mean("anon"), file_mib=mean("file_bytes"),
               pss_per_vm_mib=pss/MIB/n,
               cpu_s=(samples[-1]["cpu_us"]-samples[0]["cpu_us"])/1e6,
               min_free_mib=min(s["free"] for s in samples)/MIB,
               cap_events=samples[-1]["events"]["max"],
               cap_events_window=samples[-1]["events"]["max"]-samples[0]["events"]["max"],
               **totals)
    return row, builds


def summarize(trials):
    rows = [row for row, _ in trials]
    levels = sorted({r["sessions"] for r in rows})
    seeds = sorted({r["seed"] for r in rows})
    expected = {(n, seed, arm) for _, n, seed, arm in matrix(levels, seeds)}
    require(levels and len(rows) == len(expected) and
            {(r["sessions"], r["seed"], r["arm"]) for r in rows} == expected,
            "unmatched or duplicate trials")
    # Only a measured eight-session reference can set the pilot budget.
    reference = [r["p99_ms"] for r in rows if r["sessions"] == 8 and r["arm"] == "B"
                 and not r.get("failed")]
    budget = 1.10 * st.median(reference) if len(reference) == len(seeds) else None
    output = []
    for n in levels:
        block = {}
        for arm in ARMS:
            group = [(r, b) for r, b in trials if r["sessions"] == n and r["arm"] == arm]
            failures = sum(bool(r.get("failed")) for r, _ in group)
            if failures:
                block[arm] = dict(sessions=n, arm=arm, trials=len(group), failures=failures,
                                  budget_ms=budget, passes=False)
                continue
            builds = [c for _, batch in group for c in batch]
            worst = max(r["p99_ms"] for r, _ in group)
            means = {key: st.mean(r[key] for r, _ in group) for key in
                     ("mean_mib", "idle_mib", "anon_mib", "file_mib", "pss_per_vm_mib", "cpu_s")}
            row = dict(sessions=n, arm=arm, trials=len(group), failures=0, **latency(builds),
                       worst_trial_p99_ms=worst, budget_ms=budget,
                       passes=worst <= budget if budget is not None else None,
                       **means, mean_per_vm_mib=means["mean_mib"]/n,
                       peak_mib=max(r["peak_mib"] for r, _ in group),
                       cap_events=sum(r["cap_events"] for r, _ in group))
            block[arm] = row
        for row in block.values():
            for key, ref in (("stock", block["A"]), ("reporting", block["B"])):
                if row["failures"] or ref["failures"]:
                    continue
                row[f"saved_vs_{key}_pct"] = 100*(1-row["mean_mib"]/ref["mean_mib"])
                row[f"p99_vs_{key}_pct"] = 100*(row["p99_ms"]/ref["p99_ms"]-1)
            output.append(row)
    passing = {a: [r["sessions"] for r in output if r["arm"] == a and r["passes"]]
               for a in ARMS} if budget is not None else None
    return dict(budget_ms=budget, limit_mib=LIMIT, levels=levels, seeds=seeds,
                passing=passing, rows=output)


def read(roots, include_failures=False, *, audit=False):
    trials, seen = [], set()
    common = None
    sources = {p: digest(BENCH/p) for p in
               ("m5/run.py", "m3/run.py", "m3/arms.py", "m2/run.py", "mvp.toml")}
    planned = set()
    for root in roots:
        meta = load(root/"manifest.json")
        # The original registry predates the additional P arm. A/B/F are unchanged.
        original = {**sources, "m3/arms.py": "82457e83308f7ece7d17d7f58d19d5d3baeff3f762ba80bbf94ca434a278b6bc"}
        require(meta["sources"] in (sources, original), "use the runner revision recorded in the manifest")
        specs = list(matrix(meta["levels"], meta["seeds"]))
        require(meta["schema"] == 3 and meta["limit_mib"] == LIMIT and meta["interval_ms"] == 250
                and meta["adaptive"] == settings("F") and 1 <= meta["cycles"] <= 15
                and set(meta["levels"]) <= set(LEVELS) and set(meta["seeds"]) <= set(SEEDS)
                and meta["trials"] == [s[0] for s in specs], "invalid manifest")
        identity = {k: v for k, v in meta.items() if k not in ("levels","seeds","trials","ram")}
        require(common is None or common == identity, "different binaries, hosts or settings")
        common = identity
        stopped = False
        for name, n, seed, arm in specs:
            planned.add((n, seed, arm))
            path = root/name
            if stopped and not path.exists():
                if audit:
                    trials.append((dict(sessions=n, seed=seed, arm=arm, unstarted=True), []))
                continue  # a subsequent directory must supply every unstarted trial
            if (include_failures or audit) and (path/"failure.json").is_file():
                reason = load(path/"failure.json")["error"]
                require(reason and not (path/"complete").exists(), "ambiguous outcome")
                trials.append((dict(sessions=n, seed=seed, arm=arm, failed=reason), []))
                stopped = True
            else:
                trials.append(inspect(path, n, seed, arm, meta["cycles"], seen))
    require(planned == {(r["sessions"],r["seed"],r["arm"]) for r,_ in trials},
            "unstarted trial missing from continuation")
    return trials


def write_csv(path, rows):
    with path.open("w", encoding="utf8", newline="") as f:
        columns = dict.fromkeys(key for row in rows for key in row)
        writer = csv.DictWriter(f, fieldnames=list(columns), lineterminator="\n")
        writer.writeheader()
        for row in rows:
            writer.writerow({k: round(v, 4) if isinstance(v, float) else v for k, v in row.items()})


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("runs", type=Path, nargs="+")
    parser.add_argument("--out", type=Path)
    parser.add_argument("--include-failures", action="store_true",
                        help="record explicit failure markers as disqualified trials")
    parser.add_argument("--follow-up", type=Path,
                        help="audit an interrupted repeat separately from the primary matrix")
    args = parser.parse_args()
    trials = read(args.runs, args.include_failures)
    summary = summarize(trials)
    out = args.out or args.runs[0]
    out.mkdir(exist_ok=True, parents=True)
    if args.follow_up:
        audit = read([args.follow_up], audit=True)
        require(any(r.get("failed") for r,_ in audit), "supply complete repeats as regular inputs")
        write_csv(out/"follow-up.csv", [r for r,_ in audit])
        summary["follow_up"] = [dict(sessions=r["sessions"], seed=r["seed"], arm=r["arm"],
                                     status="failed" if r.get("failed") else
                                     "unstarted" if r.get("unstarted") else "completed")
                                for r,_ in audit]
    write_csv(out/"trials.csv", [r for r, _ in trials])
    write_csv(out/"comparison.csv", summary["rows"])
    data = json.dumps(summary, indent=2, allow_nan=False)
    (out/"density.json").write_text(data+"\n", encoding="utf8")
    template = Path(__file__).with_name("report.html").read_text(encoding="utf8")
    (out/"report.html").write_text(template.replace("__DATA__", data), encoding="utf8")
    print("Build budget (ms)", summary["budget_ms"], "passing levels", summary["passing"])


if __name__ == "__main__":
    main()
