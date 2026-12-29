"""Combine matching, validated M3 or M4 runs into a self-contained browser report."""
import argparse
import csv
import json
from pathlib import Path
import statistics as st
from collections import defaultdict

from analyze import analyze, lines, load, require
from m3.arms import LIMITS, settings


def combine(folders):
    jobs = {}
    boots = set()
    schedules = {}
    baseline = load(folders[0]/"manifest.json")
    omitted = []
    for folder in folders:
        manifest = load(folder/"manifest.json")
        for key in ("image","bundle","firecracker","jailer","kernel","cli","config","tools","ram","m2"):
            require(manifest[key]==baseline[key], f"{key} changed")
        if "adaptive" in manifest or "adaptive" in baseline:
            for key in ("adaptive","arms","driver"):
                require(manifest.get(key)==baseline.get(key), f"{key} changed")
            # The M4 registry was frozen before pulse arms were added.
            keys = ("E","F","G","H","I") if manifest.get("arms") == (
                "82457e83308f7ece7d17d7f58d19d5d3baeff3f762ba80bbf94ca434a278b6bc"
            ) else LIMITS
            require(manifest["adaptive"]=={arm:settings(arm) for arm in keys},
                    "recorded limits differ from analysis")
        rows,chart = analyze(folder)
        for name,series in chart.items():
            pair = [r for r in rows if r["trial"]==name]
            if not all(r["balanced_files"] for r in pair):
                omitted.append(f"{folder.name}/{name}")
                continue
            require(name not in jobs, f"duplicate pair {name}")
            meta = load(folder/name/"block.json")
            for info in meta["boots"]:
                boot=info["guest"]["boot_id"]
                require(boot not in boots, "reused session across trial groups")
                boots.add(boot)
            key = meta["trace"], name.split("-")[1], meta["duration"]
            require(schedules.setdefault(key,meta["plans"])==meta["plans"], "schedule drift")
            jobs[name] = dict(summary=pair,series=series,trace=meta["trace"],
                              duration=meta["duration"],source=folder.name)
    require(jobs, "no balanced trial")
    return jobs,omitted


def comparisons(folders,jobs):
    """Pool individual builds, never the two slot medians. Keep each opponent separate."""
    roots = {p.name:p for p in folders}
    groups = defaultdict(list)
    for name,j in jobs.items():
        pair = "".join(sorted(r["arm"] for r in j["summary"]))
        for row in j["summary"]:
            path = roots[j["source"]]/name
            slot = row["slot"]
            builds = [c for c in lines(path/f"{slot}.jsonl")
                      if c["step"]["tool"]=="build"]
            restores = [e["elapsed_ns"]/1e6 for e in lines(path/f"{slot}-policy.jsonl")
                        if e["event"]=="zero"]
            key = j["trace"], j["duration"], pair, row["arm"]
            groups[key].append((row,builds,restores))
    result = []
    for (trace,seconds,pair,arm),data in sorted(groups.items()):
        rows,builds,restores = zip(*data)
        build = [c["latency_ms"] for run in builds for c in run]
        guest = [c["result"]["elapsed_us"]/1000 for run in builds for c in run]
        pre_dispatch = [c["wake_ms"] for run in builds for c in run]
        restore = [v for run in restores for v in run]
        def mean(key):
            return st.mean(r[key] for r in rows) if rows[0][key] is not None else None
        result.append(dict(trace=trace,pair=pair,arm=arm,seconds=seconds,runs=len(rows),
                           slots="".join(sorted(r["slot"][-1] for r in rows)),
                           builds=len(build),mean_mib=mean("mean_mib"),idle_mib=mean("idle_mib"),
                           peak_mib=mean("peak_mib"),cpu_s=mean("cpu_s"),
                           build_ms=st.median(build),max_ms=max(build),
                           guest_ms=st.median(guest),before_dispatch_ms=st.median(pre_dispatch),
                           inflations=sum(r["inflations"] for r in rows),
                           restore_ms=st.median(restore) if restore else None,
                           refaults=sum(r["refaults"] for r in rows)))
    return result


def render(folders):
    require(len({p.name for p in folders})==len(folders),"use distinct run directory names")
    jobs,omitted = combine(folders)
    grouped = comparisons(folders,jobs)
    rows = [r for j in jobs.values() for r in j["summary"]]
    for name,records in (("paired",rows),("comparisons",grouped)):
        with (folders[0]/f"{name}.csv").open("w",newline="",encoding="utf8") as file:
            w=csv.DictWriter(file,fieldnames=list(records[0]),lineterminator="\n")
            w.writeheader()
            for row in records:
                w.writerow({k:round(v,4) if isinstance(v,float) else v for k,v in row.items()})
    data = json.dumps(dict(jobs=jobs,omitted=omitted,grouped=grouped,limits=LIMITS),
                      separators=(",",":")).replace("<","\\u003c")
    html = Path(__file__).with_name("report.html").read_text(encoding="utf8")
    if any(r["arm"] in LIMITS and r["arm"]!="E" for r in rows):
        html = html.replace("PageRoost · M3","PageRoost · M4").replace("/ &nbsp; M3 &nbsp;", "/ &nbsp; M4 &nbsp;")
    (folders[0]/"report.html").write_text(html.replace("/*DATA*/",data),encoding="utf8")
    print(len(jobs),"pairs,",sum(r["commands"] for r in rows),"commands, excluded",omitted)


if __name__=="__main__":
    ap=argparse.ArgumentParser(description=__doc__)
    ap.add_argument("folders",type=Path,nargs="+")
    render(ap.parse_args().folders)
