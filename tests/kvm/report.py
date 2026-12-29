"""Validate a completed M1 smoke log and report observed timings."""
import argparse
import json
import math
import statistics
from pathlib import Path


def summarize(rows, expected):
    if len(rows) != expected or expected < 1:
        raise ValueError(f"expected {expected} boots, got {len(rows)}")
    boots = set()
    images = set()
    for row in rows:
        g = row["guest"]
        valid = (g["pid"] == 1 and g["op"] == "probe" and g["version"] == 1
                 and g["profile"] == "minimal-v1" and g["available_kib"] > 0
                 and g["boot_id"] and g["kernel"] == "6.12.123-pageroost"
                 and row["vmm_uid"] != 0 and row["port"] == 5000
                 and 0 < row["api_ms"] <= row["ready_ms"] < math.inf
                 and all(g[key] is True for key in
                         ("work_writable", "root_readonly", "memory_controller", "reporting")))
        if not valid:
            raise ValueError(f"invalid health record {row}")
        boots.add(g["boot_id"])
        images.add(g["image"])
    if len(boots) != expected or len(images) != 1:
        raise ValueError("duplicate boot ID or inconsistent guest image")
    result = {"boots": expected, "unique_boot_ids": len(boots), "image": images.pop()}
    for field in ["api_ms", "ready_ms"]:
        times = sorted(row[field] for row in rows)
        result[field] = {"median": statistics.median(times),
                         "p95": times[math.ceil(len(times) * 0.95) - 1],
                         "max": times[-1]}
    return result


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("log", type=Path)
    parser.add_argument("--expected", type=int, default=50)
    opts = parser.parse_args()
    with opts.log.open(encoding="utf-8") as stream:
        print(json.dumps(summarize([json.loads(line) for line in stream], opts.expected), indent=2))
