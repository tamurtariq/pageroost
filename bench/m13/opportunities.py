"""Identify intervals of sustained saturation in historical M12 traces."""
import argparse
from pathlib import Path
import sys

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from m12.analyze import lines, load, permits, require
from m13.run import ELASTIC


def count(path):
    events = []
    for slot in load(path/"boots.json"):
        profiles = load(path/f"{slot}-profiles.json")["builds"]
        grants = [e for e in lines(path/f"{slot}-policy.jsonl") if e.get("admission")]
        for i, (profile, event) in enumerate(zip(profiles, grants, strict=True)):
            require(profile["id"] == event["action"]["id"], "wrong profile")
            events.append((event, slot, i, profile["elapsed_us"]*1000))
    permits(e for e, *_ in events)
    config = ELASTIC["elastic"]
    models = {}
    warm = waits = opportunities = 0
    holds = [(e['admission']['admitted_ns'], e['admission']['finished_ns']) for e, *_ in events]
    active = []
    for event, slot, ordinal, elapsed in sorted(events, key=lambda t:t[0]["admission"]["admitted_ns"]):
        p = event["admission"]
        cost, window = models.get(slot, (config["floor_ns"], []))
        if ordinal:
            warm += 1
            waits += p["capacity_wait"]
            # Freeze observed M12 holds. Count only if the same three leases
            # spanned queue entry and both the cost and full stagger budget.
            threshold = p["queued_ns"] + max(cost, ELASTIC["stagger_ns"])
            occupied = sum(start <= p["queued_ns"] and end > threshold for start, end in holds)
            if p["capacity_wait"] and occupied == ELASTIC["lanes"]:
                opportunities += 1
        active = [(start,end) for start,end in active if end > p["admitted_ns"]]
        if ordinal:
            window = (window + [elapsed])[-config["history"]:]
            excess = elapsed-min(window) if active else 0
            cost = max(config["floor_ns"], (3*cost + min(excess,config["ceiling_ns"]))//4)
            models[slot] = cost, window
        active.append((p["admitted_ns"],p["finished_ns"]))
    return warm, waits, opportunities


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("root", type=Path)
    args = parser.parse_args()
    require(load(args.root/"manifest.json")["schema"] == 12, "expected M12")
    print("block,incremental,capacity_waits,sustained_at_threshold")
    for marker in sorted(args.root.glob("n*-r*-a*/complete")):
        block = marker.parent
        print(block.name, *count(next(block.glob("n*-r*-m12"))), sep=",")
