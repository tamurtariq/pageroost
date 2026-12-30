"""Replay host contention decisions, verify AC coverage and compare matched rounds."""
import argparse
from bisect import bisect_right
import csv
import json
from math import isfinite
from pathlib import Path
from statistics import mean, median
import sys

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from m5.analyze import inspect, lines, load, metrics, require, write_csv
from m7.analyze import audit
from m8.analyze import scheduling
from m9.analyze import adaptive
from m10.analyze import counters, join
from m11.run import ARMS, BENCH, CYCLES, LEVELS, LIMIT, ROUNDS, SEEDS, SOURCES, digest, plan, settings


def validate(meta):
    require(meta["schema"] == 11 and meta["limit_mib"] == LIMIT and
            meta["interval_ms"] == 250 and meta["seed"] in SEEDS and
            meta["cycles"] == CYCLES and meta["arms"] == ARMS and
            meta["selected"] == settings("Q"), "unexpected M11 configuration")
    require(meta["sources"] == {p: digest(BENCH/p) for p in SOURCES}, "runner drift")
    require(meta["orders"] == {str(n): [plan(n,r) for r in ROUNDS] for n in LEVELS}, "order drift")
    require(set(meta["binaries"]) == set(ARMS) and len(set(meta["binaries"].values())) == 4,
            "missing independent controls")
    return {name:value for value,name in (x.split() for x in meta["image"].splitlines())}["image-id"]


def classify(cpu):
    load = cpu["load"]
    counters(load, ["home_permille", "other_permille", "interval_ns"])
    home, other = load["home_permille"], load["other_permille"]
    require(max(home,other) <= 1000 and load["interval_ns"] > 0, "invalid CPU load")
    hot = home >= 750 and home-other >= 300
    wait = cpu["wait_ns"]
    queued = wait >= 1_000_000 and 20*wait >= cpu["runtime_ns"]
    return wait >= 4_000_000, hot or queued, not hot and wait <= 500_000


def power(folder):
    with folder.with_suffix(".csv").open(encoding="utf-8-sig") as f:
        samples = [{k:float(v) for k,v in row.items()} for row in csv.DictReader(f)]
    require(len(samples) > 1 and not folder.with_suffix(".offline").exists(), "missing AC evidence")
    for s in samples:
        require(s["ac"] == 1 and all(isfinite(x) and x >= 0 for x in s.values()),
                "offline or invalid Windows sample")
    gaps = [b["epoch_ms"]-a["epoch_ms"] for a,b in zip(samples,samples[1:])]
    require(min(gaps) > 0, "Windows timestamps regressed")
    return samples


def windows(samples, trace):
    walls = [s["vms"]["m1"]["wall_ns"]/1e6 for s in samples]
    require(all(a < b for a,b in zip(walls, walls[1:])) and
            trace[0]["epoch_ms"] <= walls[0] < walls[-1] <= trace[-1]["epoch_ms"],
            "AC trace does not cover measurement")
    # Include both boundary intervals. Keep the largest gap during setup
    # or teardown visible separately, even outside every timed window.
    gaps = [(b["epoch_ms"]-a["epoch_ms"],a["epoch_ms"],b["epoch_ms"])
            for a,b in zip(trace,trace[1:])]
    gap = max(g for g,a,b in gaps if a < walls[-1] and b > walls[0])
    require(gap <= 3000, "Windows sample gap in timed window")
    window = [r for r in trace if walls[0] <= r["epoch_ms"] <= walls[-1]]
    require(len(window) > 1, "no Windows CPU samples")
    return dict(windows_samples=len(window),max_gap_ms=gap,block_max_gap_ms=max(gaps)[0],
                performance_pct=mean(s["performance_pct"] for s in window),
                frequency_mhz=mean(s["frequency_mhz"] for s in window),
                busy_pct=mean(s["busy_pct"] for s in window))


def windows_overlap(a, b, trace):
    """Each Windows counter describes the interval ending at its timestamp."""
    lo, hi = a["wall_ns"]/1e6, b["wall_ns"]/1e6
    require(trace[0]["epoch_ms"] <= lo < hi <= trace[-1]["epoch_ms"],
            "missing AC coverage for build")
    index = bisect_right(trace, lo, key=lambda r:r["epoch_ms"])
    total = {"busy_pct":0.0, "performance_pct":0.0}
    count = 0
    while lo < hi:
        entry = trace[index]
        end = min(hi,entry["epoch_ms"])
        for k in total:
            total[k] += (end-lo)*entry[k]
        count += 1
        index += 1
        lo = end
    return dict(win_samples=count,**{"win_"+k:value/((b["wall_ns"]/1e6)-(a["wall_ns"]/1e6))
                                     for k,value in total.items()})


def host_rows(path, slot, boot, label, vcpu, trace):
    records = join(path,slot,boot,label)
    host = load(path/f"{slot}-host.json")
    require(host["boot_id"] == boot["guest"]["boot_id"], "stale host profile")
    events = [e for e in lines(path/f"{slot}-policy.jsonl")
              if e["event"] == "command" and e["action"].get("tool") == "build"]
    prev = 0
    for row, raw, event in zip(records,host["builds"],events,strict=True):
        a,b = raw["before"],raw["after"]
        require(row["id"] == raw["id"] == event["action"]["id"], "wrong build")
        require(a["tid"] == b["tid"] == vcpu["tid"], "wrong vCPU")
        require(prev < a["ns"] <= event["dispatch_ns"] <= event["ns"] <= b["ns"],
                "host sample does not enclose command")
        prev = b["ns"]
        row.update(windows_overlap(a,b,trace))
        keys = ["runtime_ns","wait_ns","slices","migrations","psi_us"]
        counters(a,keys)
        counters(b,keys)
        require(all(a[k] <= b[k] for k in keys), "host counter regression")
        row.update(start_ns=a["ns"], end_ns=b["ns"], host_ms=(b["ns"]-a["ns"])/1e6,
                   run_ms=(b["runtime_ns"]-a["runtime_ns"])/1e6,
                   queue_ms=(b["wait_ns"]-a["wait_ns"])/1e6,
                   psi_ms=(b["psi_us"]-a["psi_us"])/1e3, runnable=a["runnable"],
                   migrations=b["migrations"]-a["migrations"], slices=b["slices"]-a["slices"])
        if label in ("m10","m11"):
            cpu = event["cpu"]
            p = boot["placement"]
            require(a["allowed"] == p["allowed" if cpu["was_wide"] else "siblings"] and
                    b["allowed"] == p["allowed" if cpu["wide"] else "siblings"], "wrong affinity")
            if label == "m11":
                classify(cpu)
                row.update(**cpu["load"])
        else:
            require(a["allowed"] == b["allowed"] == vcpu["allowed"], "control mask changed")
    return records


def profile(builds):
    warm = [r for r in builds if not r["cold"]]
    for r in warm:
        r["overlap"] = sum(other["start_ns"] < r["end_ns"] and other["end_ns"] > r["start_ns"]
                           for other in warm)-1
    cutoff = metrics.quantile([r["latency_ms"] for r in warm],.99)
    tail = [r for r in warm if r["latency_ms"] >= cutoff]
    summary = dict(queue_p99_ms=metrics.quantile([r["queue_ms"] for r in warm],.99),
                   major_builds=sum(r["major"]>0 for r in warm),
                   tail_builds=len(tail), tail_major=sum(r["major"]>0 for r in tail))
    for prefix,rows in [("mean",warm),("tail",tail)]:
        for key in ["latency_ms","run_ms","queue_ms","psi_ms","overlap","outside_ms","gcc_ms","link_ms",
                    "win_busy_pct","win_performance_pct"]:
            summary[prefix+"_"+key] = mean(r[key] for r in rows)
    return summary


def trial(folder, spec, n, meta, image, seen, trace, *, static_candidate=False):
    path, label = folder/spec["name"], spec["label"]
    arm = ARMS["m8"] if static_candidate else ARMS[label]
    row, _ = inspect(path, n, meta["seed"], arm, CYCLES[str(n)], seen)
    boots, samples = load(path/"boots.json"), lines(path/"samples.jsonl")
    row.update(**spec, **audit(path,label,image), **windows(samples,trace))
    for b in boots.values():
        require(b.get("contention_aware",False) is (label=="m11") and
                b.get("isolate_cold_start",False) is (label in ("m11","m10")),
                "incorrect scheduling mode")
    if label in ("m11","m10"):
        row.update(adaptive(path,meta["topology"],boots,samples,isolate=True,
                            classify=classify if label=="m11" else None))
    else:
        if static_candidate:
            require(all(b["adaptive_cpu"] is False for b in boots.values()), "unexpected adaptive mode")
        else:
            require(all("adaptive_cpu" not in b for b in boots.values()), "unexpected control")
        mode = "m8" if static_candidate else label
        row.update(scheduling(meta["topology"],mode,boots,samples,siblings=mode=="m8"))
    records = [dict(sessions=n,label=label,round=spec["round"],**r) for slot,b in boots.items()
               for r in host_rows(path,slot,b,label,samples[0]["vms"][slot]["vcpu"],trace)]
    require(len(records) == n+row["builds"], "incomplete host profiles")
    row.update(profile(records))
    return row,records


def block(root,n,number,failures, *, design=plan):
    expected = design(n,number)
    prefix = f"n{n}-r{number}-a"
    attempts = [p for p in root.glob(prefix+"*") if p.is_dir()]
    for i in range(1,len(attempts)+1):
        folder = root/f"{prefix}{i}"
        order = lines(folder/"order.jsonl")
        require(order and order == expected[:len(order)], "wrong trial order")
        if (folder/"failed").exists():
            require(not (folder/"complete").exists(), "conflicting block markers")
            failures.append(dict(block=folder.name,error=(folder/"failed").read_text().strip()))
            continue
        require(i == len(attempts) and order == expected and (folder/"complete").is_file()
                and (folder/"finished").is_file(), "incomplete or duplicate block")
        return folder
    raise ValueError(f"no complete block at {n} sessions, round {number}")


def aggregate(n, label, rows, builds, *, rounds=ROUNDS):
    positions = {r["position"] for r in rows}
    require(sorted(r["round"] for r in rows)==list(rounds) and
            len(positions)==len(rounds) and positions.issubset(ROUNDS), "unbalanced rounds")
    times = [r["latency_ms"] for r in builds if not r["cold"]]
    require(len(times)==sum(r["builds"] for r in rows), "incomplete latency pool")
    p99 = [r["p99_ms"] for r in rows]
    result = dict(sessions=n,label=label,builds=len(times),
                  median_p99_ms=median(p99),min_p99_ms=min(p99),max_p99_ms=max(p99),
                  pooled_p99_ms=metrics.quantile(times,.99))
    for k in ("mean_mib","idle_mib","performance_pct","busy_pct","frequency_mhz",
              "mean_queue_ms","tail_queue_ms","tail_run_ms","tail_overlap","tail_psi_ms",
              "tail_win_busy_pct","tail_win_performance_pct"):
        result[k] = mean(r[k] for r in rows)
    for k in ("wide_builds","acute","sustained","recovered","major_builds","tail_builds","tail_major"):
        if k in rows[0]:
            result[k] = sum(r[k] for r in rows)
    return result


def compare(n, control, trials, *, candidate="m11", rounds=ROUNDS):
    def arm(label):
        rows = sorted((r for r in trials if r["label"]==label),key=lambda r:r["round"])
        require([r["round"] for r in rows] == list(rounds),"incomplete pairs")
        return rows
    a,b = arm(candidate),arm(control)
    require(all(x["builds"]==y["builds"] for x,y in zip(a,b)), "unequal builds")
    x,y = (mean(r["mean_mib"] for r in rows) for rows in (a,b))
    return dict(sessions=n,control=control,saved_mib=y-x,saved_pct=100*(1-x/y),
                lower_memory_rounds=sum(i["mean_mib"]<j["mean_mib"] for i,j in zip(a,b)),
                faster_rounds=sum(i["p99_ms"]<j["p99_ms"] for i,j in zip(a,b)),
                within_10pct_rounds=sum(i["p99_ms"]<=1.1*j["p99_ms"] for i,j in zip(a,b)),
                median_paired_p99_delta_pct=median(100*(i["p99_ms"]/j["p99_ms"]-1) for i,j in zip(a,b)))


def read(root, levels):
    meta = load(root/"manifest.json")
    image = validate(meta)
    old = load(BENCH/"results/m10-manifest.json")
    original = {k:v == old["binaries"][k] for k,v in meta["binaries"].items() if k!="m11"}
    same_guest = all(meta[k] == old[k] for k in ("image","fixture","firecracker","jailer"))
    trials, builds, failures, summary, comparisons, seen = [],[],[],[],[],set()
    for n in levels:
        local, records = [],[]
        for number in ROUNDS:
            folder = block(root,n,number,failures)
            trace = power(folder)
            for spec in plan(n,number):
                row, batch = trial(folder,spec,n,meta,image,seen,trace)
                local.append(row)
                records.extend(batch)
        for label in ARMS:
            summary.append(aggregate(n,label,[r for r in local if r["label"]==label],
                                     [r for r in records if r["label"]==label]))
            if label!="m11":
                comparisons.append(compare(n,label,local))
        trials.extend(local)
        builds.extend(records)
    return dict(meta=meta, original_controls=original, original_guest=same_guest,
                trials=trials,summary=summary,comparisons=comparisons,failures=failures), builds


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("root",type=Path)
    parser.add_argument("--levels",type=int,nargs="+",choices=LEVELS,default=LEVELS)
    parser.add_argument("--out",type=Path,required=True)
    args = parser.parse_args()
    data, builds = read(args.root,args.levels)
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
