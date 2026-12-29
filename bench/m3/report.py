"""Combine matching, validated M3 runs into a self-contained browser report."""
import argparse
import csv
import json
from pathlib import Path

from analyze import analyze, load, require


def combine(folders):
    jobs = {}
    baseline = load(folders[0]/"manifest.json")
    omitted = []
    for folder in folders:
        manifest = load(folder/"manifest.json")
        for key in ("image","bundle","firecracker","jailer","kernel","cli","config","tools","ram","m2"):
            require(manifest[key]==baseline[key], f"{key} changed")
        rows,chart = analyze(folder)
        for name,series in chart.items():
            pair = [r for r in rows if r["trial"]==name]
            if not all(r["balanced_files"] for r in pair):
                omitted.append(f"{folder.name}/{name}")
                continue
            require(name not in jobs, f"duplicate pair {name}")
            meta = load(folder/name/"block.json")
            jobs[name] = dict(summary=pair,series=series,trace=meta["trace"],
                              duration=meta["duration"],source=folder.name)
    require(jobs, "no balanced trial")
    return jobs,omitted


def render(folders):
    jobs,omitted = combine(folders)
    rows = [r for j in jobs.values() for r in j["summary"]]
    with (folders[0]/"paired.csv").open("w",newline="",encoding="utf8") as file:
        w=csv.DictWriter(file,fieldnames=list(rows[0]),lineterminator="\n")
        w.writeheader()
        for row in rows:
            w.writerow({k:round(v,4) if isinstance(v,float) else v for k,v in row.items()})
    data = json.dumps(dict(jobs=jobs,omitted=omitted),separators=(",",":")).replace("<","\\u003c")
    html = Path(__file__).with_name("report.html").read_text(encoding="utf8")
    (folders[0]/"report.html").write_text(html.replace("/*DATA*/",data),encoding="utf8")
    print(len(jobs),"pairs,",sum(r["commands"] for r in rows),"commands, excluded",omitted)


if __name__=="__main__":
    ap=argparse.ArgumentParser(description=__doc__)
    ap.add_argument("folders",type=Path,nargs="+")
    render(ap.parse_args().folders)
