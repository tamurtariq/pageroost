"""M9: three fresh, position-balanced rounds per fleet size, on the M7 guest."""
import argparse
import json
import os
from pathlib import Path
import platform
import sys
import time

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from m5 import run as fleet
from m8.run import BENCH, CYCLES, LEVELS, LIMIT, SEEDS, check, digest, settings, topology, vcpu

ARMS = {"m9": "Q", "m8": "Q", "native": "B"}
SOURCES = ("m9/run.py", "m8/run.py", "m5/run.py", "m3/run.py", "m3/arms.py", "m2/run.py", "mvp.toml")
FIRST = {8: ["m9", "m8", "native"], 4: ["m8", "native", "m9"], 6: ["native", "m9", "m8"]}


def plan(n):
    start = FIRST[n]
    return [dict(name=f"n{n}-r{r+1}-{label}", label=label, round=r+1, position=i+1)
            for r in range(3) for i, label in enumerate(start[r:] + start[:r])]


def trial(args, spec):
    path = args.out/spec["name"]
    label = spec["label"]
    args.cli = getattr(args, label)
    os.environ["PAGEROOST_PERSISTENT_VSOCK"] = "true"
    for flag in ("SPREAD_VCPUS", "ALLOW_SIBLINGS", "ADAPTIVE_CPU"):
        os.environ.pop("PAGEROOST_"+flag, None)
    if label == "m9":
        os.environ["PAGEROOST_ADAPTIVE_CPU"] = "true"
    if label == "m8":
        os.environ["PAGEROOST_SPREAD_VCPUS"] = "true"
        os.environ["PAGEROOST_ALLOW_SIBLINGS"] = "true"
    capture = fleet.host.capture

    def observe(vm, start, slow):
        sample = capture(vm, start, slow)
        before = time.monotonic_ns()
        cpu = vcpu(vm)
        cpu.update(before_ns=before, after_ns=time.monotonic_ns())
        sample["vcpu"] = cpu
        return sample

    fleet.host.capture = observe
    try:
        fleet.trial(args, spec["name"], args.n, args.seed, ARMS[label])
    except BaseException as error:
        if path.is_dir():
            (path/"failure.json").write_text(json.dumps(dict(error=repr(error))))
        raise
    finally:
        fleet.host.capture = capture


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for arg in (*ARMS, "cache", "out"):
        parser.add_argument(arg, type=Path)
    parser.add_argument("n", type=int, choices=LEVELS)
    parser.add_argument("--seed", type=int, choices=SEEDS, default=5)
    parser.add_argument("number", type=int, choices=(1, 2, 3))
    args = parser.parse_args()
    check(all(not Path(f"/srv/pageroost-m{i}").exists() for i in range(1,9)), "slot in use")
    image = args.cache/"image"
    args.out.mkdir(parents=True, exist_ok=True)
    args.cycles = CYCLES[str(args.n)]
    meta = dict(schema=9, cycles=CYCLES, seed=args.seed, limit_mib=LIMIT,
                interval_ms=fleet.STEP//10**6, arms=ARMS, selected=settings("Q"),
                orders={str(n):plan(n) for n in LEVELS},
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
    check(len(set(meta["binaries"].values())) == 3, "expected independent release binaries")
    manifest = args.out/"manifest.json"
    if manifest.exists():
        check(json.loads(manifest.read_text()) == meta, "host, runner or image changed")
    else:
        with manifest.open("x") as f:
            json.dump(meta, f, indent=2)
    # A service runs one three-arm block. A failed block stays intact,
    # and only the entire block can be repeated.
    attempt = 1
    while True:
        block = args.out/f"n{args.n}-r{args.number}-a{attempt}"
        if not block.exists():
            break
        check((block/"failed").exists() and not (block/"complete").exists(),
              "earlier block complete or interrupted without a failure record")
        attempt += 1
    block.mkdir()
    args.out = block
    for spec in plan(args.n):
        if spec["round"] != args.number:
            continue
        with (block/"order.jsonl").open("a") as f:
            print(json.dumps(spec), file=f)
        try:
            trial(args, spec)
        except BaseException:
            (block/"failed").write_text(spec["name"]+"\n")
            raise
    (block/"complete").write_text("ok\n")


if __name__ == "__main__":
    main()
