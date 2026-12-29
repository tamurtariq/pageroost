"""Matched WSL2 CPU placement trials on the frozen M7 image and M5 schedule."""
import argparse
import json
import os
from pathlib import Path
import platform
import sys

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from m5 import run as fleet
from m5.run import BENCH, LIMIT, LEVELS, SEEDS, check, digest, settings

ARMS = {"m8": "Q", "m7": "Q", "native": "B"}
SOURCES = ("m8/run.py", "m5/run.py", "m3/run.py", "m3/arms.py", "m2/run.py", "mvp.toml")
CYCLES = {"4": 4, "6": 4, "8": 8}


def topology():
    root = Path("/sys/devices/system/cpu")
    return {str(cpu): (root/f"cpu{cpu}/topology/thread_siblings_list").read_text().strip()
            for cpu in sorted(os.sched_getaffinity(0))}


def vcpu(vm):
    if not hasattr(vm, "vcpu_path"):
        tasks = Path(f"/proc/{vm.pid}/task")
        threads = [p for p in tasks.iterdir() if (p/"comm").read_text().strip() == "fc_vcpu 0"]
        check(len(threads) == 1, "expected one Firecracker vCPU")
        vm.vcpu_path = threads[0]
    task = vm.vcpu_path
    tid = int(task.name)
    runtime, wait, slices = map(int, (task/"schedstat").read_text().split())
    migrations = next(int(line.split(":")[1]) for line in (task/"sched").read_text().splitlines()
                      if line.startswith("se.nr_migrations"))
    return dict(tid=tid, allowed=sorted(os.sched_getaffinity(tid)), migrations=migrations,
                runtime_ns=runtime, wait_ns=wait, slices=slices)


def trial(args, label):
    name = f"n{args.n}-s{args.seed}-{label}"
    path = args.out/name
    check(not path.exists(), "trial already exists")
    args.cli = args.candidate if label == "m8" else args.m7
    os.environ["PAGEROOST_PERSISTENT_VSOCK"] = "true"
    if label == "m8":
        os.environ["PAGEROOST_SPREAD_VCPUS"] = "true"
    else:
        os.environ.pop("PAGEROOST_SPREAD_VCPUS", None)
    # Extend the observer only. The immutable M5 replay owns the dispatch clock,
    # workload, cap, warmup, safety checks, final verification and teardown.
    capture = fleet.host.capture

    def observe(vm, start, slow):
        sample = capture(vm, start, slow)
        sample["vcpu"] = vcpu(vm)
        return sample

    fleet.host.capture = observe
    try:
        fleet.trial(args, name, args.n, args.seed, ARMS[label])
    except BaseException as error:
        if path.is_dir():
            (path/"failure.json").write_text(json.dumps(dict(error=repr(error))))
        raise
    finally:
        fleet.host.capture = capture


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for arg in ("candidate", "m7", "cache", "out"):
        parser.add_argument(arg, type=Path)
    parser.add_argument("n", type=int, choices=LEVELS)
    parser.add_argument("labels", nargs="+", choices=ARMS)
    parser.add_argument("--seed", type=int, choices=SEEDS, default=5)
    args = parser.parse_args()
    check(all(not Path(f"/srv/pageroost-m{i}").exists() for i in range(1,9)), "slot in use")
    check(len(set(args.labels)) == len(args.labels), "duplicate trial")
    image = args.cache/"image"
    args.out.mkdir(parents=True, exist_ok=True)
    args.cycles = CYCLES[str(args.n)]
    meta = dict(schema=8, cycles=CYCLES, seed=args.seed, limit_mib=LIMIT,
                interval_ms=fleet.STEP//10**6, arms=ARMS, selected=settings("Q"),
                sources={p: digest(BENCH/p) for p in SOURCES},
                cpu=next(line.split(":",1)[1].strip() for line in
                         Path("/proc/cpuinfo").read_text().splitlines()
                         if line.startswith("model name")),
                topology=topology(), kernel=platform.release(), python=platform.python_version(),
                cli=digest(args.candidate), m7_cli=digest(args.m7),
                firecracker=digest(args.cache/"bin/firecracker"),
                jailer=digest(args.cache/"bin/jailer"), fixture=digest(image/"bundle.sha256"),
                image=(image/"SHA256SUMS").read_text(),
                thp=Path("/sys/kernel/mm/transparent_hugepage/enabled").read_text().strip())
    check(len(meta["topology"]) >= args.n, "insufficient logical CPUs for spread placement")
    check(meta["cli"] != meta["m7_cli"], "use the original M7 supervisor for both controls")
    manifest = args.out/"manifest.json"
    if manifest.exists():
        check(json.loads(manifest.read_text()) == meta, "host, runner or image changed")
    else:
        with manifest.open("x") as f:
            json.dump(meta, f, indent=2)
    for label in args.labels:
        trial(args, label)


if __name__ == "__main__":
    main()
