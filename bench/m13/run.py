"""M13 adaptive build admission on M8 sibling masks, using M11 instrumentation."""
import argparse
import json
import os
from pathlib import Path
import platform
import sys

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from m11 import run as prior
from m11.run import (BENCH, CYCLES, LEVELS, ROUNDS, SEEDS, check, digest,
                     fleet, settings, topology)

ARMS = {"m13":"Q", "m12":"Q", "m8":"Q", "native":"B"}
SOURCES = ("m13/run.py", "../scripts/m13-benchmark.ps1", *prior.SOURCES)
LIMITS = {"4":5120, "6":7168, "8":8192}
ADMISSION = dict(lanes=3, gap_ns=16_000_000, stagger_ns=8_000_000, queue_ns=4_000_000_000)


ELASTIC = dict(ADMISSION, elastic=dict(max_lanes=8, floor_ns=4_000_000,
                                        ceiling_ns=40_000_000, history=8))


def plan(n, number):
    # All positions and all directed predecessor pairs once per level.
    labels = list(ARMS)
    offset = LEVELS.index(n) + number - 1
    order = [labels[(offset+i)%4] for i in (0,1,3,2)]
    return [dict(name=f"n{n}-r{number}-{label}", label=label, round=number, position=i+1)
            for i,label in enumerate(order)]


def trial(args,spec):
    # Keep M8 placement and the M11 observer identical for both gates.
    for key in ("PAGEROOST_LIMIT_BUILDS", "PAGEROOST_ADAPTIVE_ADMISSION"):
        os.environ.pop(key, None)
    label = spec["label"]
    if label in ("native", "m8"):
        return prior.trial(args, spec)
    local = argparse.Namespace(**vars(args))
    local.m8 = getattr(args, label)
    os.environ["PAGEROOST_LIMIT_BUILDS"] = "true"
    if label == "m13":
        os.environ["PAGEROOST_ADAPTIVE_ADMISSION"] = "true"
    try:
        prior.trial(local, dict(spec, label="m8"))
    finally:
        os.environ.pop("PAGEROOST_LIMIT_BUILDS", None)
        os.environ.pop("PAGEROOST_ADAPTIVE_ADMISSION", None)


def verify_controls(meta):
    old = json.loads((BENCH/"results/m12-manifest.json").read_text())
    original = {k: meta["binaries"][k] == old["binaries"][k] for k in ("m12","m8","native")}
    same_guest = all(meta[k] == old[k] for k in ("image","fixture","firecracker","jailer"))
    check(all(original.values()) and same_guest, "controls or image changed since M12")
    return original, same_guest


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for arg in (*ARMS, "cache", "out"):
        parser.add_argument(arg, type=Path)
    parser.add_argument("n", type=int, choices=LEVELS)
    parser.add_argument("--seed", type=int, choices=SEEDS, default=5)
    parser.add_argument("number", type=int, choices=ROUNDS)
    parser.add_argument("attempt", type=int)
    args = parser.parse_args()
    check(all(not Path(f"/srv/pageroost-m{i}").exists() for i in range(1,9)), "slot in use")
    image = args.cache/"image"
    args.out.mkdir(parents=True, exist_ok=True)
    args.cycles = CYCLES[str(args.n)]
    # One systemd service runs one size. The M5 runner applies this cgroup limit.
    fleet.LIMIT = LIMITS[str(args.n)]
    meta = dict(schema=13, admission=ELASTIC, cycles=CYCLES, seed=args.seed, limit_mib=LIMITS,
                interval_ms=fleet.STEP//10**6, arms=ARMS, selected=settings("Q"),
                orders={str(n):[plan(n,r) for r in ROUNDS] for n in LEVELS},
                sources={p: digest(BENCH/p) for p in SOURCES},
                cpu=next(line.split(":",1)[1].strip() for line in
                         Path("/proc/cpuinfo").read_text().splitlines()
                         if line.startswith("model name")),
                topology=topology(), kernel=platform.release(), python=platform.python_version(),
                binaries={label:digest(getattr(args,label)) for label in ARMS},
                firecracker=digest(args.cache/"bin/firecracker"),
                jailer=digest(args.cache/"bin/jailer"), fixture=digest(image/"bundle.sha256"),
                image=(image/"SHA256SUMS").read_text(),
                thp=Path("/sys/kernel/mm/transparent_hugepage/enabled").read_text().strip())
    check(len(meta["topology"]) >= args.n, "insufficient logical CPUs")
    check(len(set(meta["binaries"].values())) == 4, "expected independent release binaries")
    verify_controls(meta)
    manifest = args.out/"manifest.json"
    if manifest.exists():
        check(json.loads(manifest.read_text()) == meta, "host, runner or image changed")
    else:
        with manifest.open("x") as f:
            json.dump(meta, f, indent=2)
    block = args.out/f"n{args.n}-r{args.number}-a{args.attempt}"
    block.mkdir()
    args.out = block
    for spec in plan(args.n, args.number):
        with (block/"order.jsonl").open("a") as f:
            print(json.dumps(spec), file=f)
        try:
            check(not block.with_suffix(".offline").exists(), "AC power lost")
            trial(args, spec)
        except BaseException as error:
            (block/"failed").write_text(repr(error)+"\n")
            raise
    (block/"finished").write_text("ok\n")


if __name__ == "__main__":
    main()
