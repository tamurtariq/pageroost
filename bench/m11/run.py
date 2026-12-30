"""M11 four-period Williams design on a common M10 guest."""
import argparse
import contextlib
import threading
import json
import os
from pathlib import Path
import platform
import sys
import time

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from m5 import run as fleet
from m8.run import BENCH, LEVELS, LIMIT, SEEDS, check, digest, settings, topology, vcpu

from m10.run import CYCLES, SOURCES as M10_SOURCES, profiles

ARMS = {"m11":"Q", "m10":"Q", "m8":"Q", "native":"B"}
SOURCES = ("m11/run.py", "../scripts/m11-benchmark.ps1", *M10_SOURCES)
ROUNDS = (1,2,3,4)


def plan(n, number):
    # All positions and all directed predecessor pairs once per level.
    labels = list(ARMS)
    offset = LEVELS.index(n) + number - 1
    order = [labels[(offset+i)%4] for i in (0,1,3,2)]
    return [dict(name=f"n{n}-r{number}-{label}", label=label, round=number, position=i+1)
            for i,label in enumerate(order)]


def snapshot(vm):
    task = vcpu(vm)
    psi = Path("/proc/pressure/cpu").read_text().splitlines()[0]
    task.update(psi_us=int(psi.split("total=")[1]),
                runnable=int(Path("/proc/loadavg").read_text().split()[3].split("/")[0]),
                wall_ns=time.time_ns(), ns=time.monotonic_ns())
    return task


def instrument(vm):
    # The observer runs identically for all controls. Buffer records so the
    # scheduled path never writes a file per sample.
    records = []
    execute = vm.execute

    def measured(tool, *args, **kwargs):
        if tool != "build":
            return execute(tool, *args, **kwargs)
        before = snapshot(vm)
        result = execute(tool, *args, **kwargs)
        records.append(dict(id=result["id"], before=before, after=snapshot(vm)))
        return result

    vm.execute = measured
    return records


def trial(args, spec):
    path = args.out/spec["name"]
    label = spec["label"]
    args.cli = getattr(args, label)
    os.environ["PAGEROOST_PERSISTENT_VSOCK"] = "true"
    for flag in ("SPREAD_VCPUS", "ALLOW_SIBLINGS", "ADAPTIVE_CPU", "ISOLATE_COLD_START", "CONTENTION_AWARE"):
        os.environ.pop("PAGEROOST_"+flag, None)
    if label == "m11":
        os.environ["PAGEROOST_CONTENTION_AWARE"] = "true"
    if label in ("m10","m11"):
        os.environ["PAGEROOST_ISOLATE_COLD_START"] = "true"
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
        if vm.slot == "m1":
            sample["wall_ns"] = time.time_ns()
        return sample

    guest, warm = fleet.actor.guest, fleet.warm
    cold_lock = threading.Lock()

    def serial_warm(vm, index):
        with cold_lock:
            warm(vm, index)

    @contextlib.contextmanager
    def profiled(args, parent, index, arm, out):
        with guest(args, parent, index, arm, out) as vm:
            host = instrument(vm)
            yield vm
            (out/f"{vm.slot}-host.json").write_text(json.dumps(dict(boot_id=vm.boot, builds=host)))
            rows = profiles(vm)
            (out/f"{vm.slot}-profiles.json").write_text(json.dumps(dict(boot_id=vm.boot, builds=rows)))
            check(len(rows) == 1+8*args.cycles, "missing profiles")

    fleet.actor.guest, fleet.warm = profiled, serial_warm
    fleet.host.capture = observe
    try:
        fleet.trial(args, spec["name"], args.n, args.seed, ARMS[label])
    except BaseException as error:
        if path.is_dir():
            (path/"failure.json").write_text(json.dumps(dict(error=repr(error))))
        raise
    finally:
        fleet.actor.guest, fleet.warm = guest, warm
        fleet.host.capture = capture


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
    meta = dict(schema=11, cycles=CYCLES, seed=args.seed, limit_mib=LIMIT,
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
