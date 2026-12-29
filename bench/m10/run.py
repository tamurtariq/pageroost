"""M10 matched cold and incremental profiles on a common instrumented image."""
import contextlib
import threading
import argparse
import json
import os
from pathlib import Path
import platform
import sys
import time

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from m5 import run as fleet
from m8.run import BENCH, LEVELS, LIMIT, SEEDS, check, digest, settings, topology, vcpu

CYCLES = {str(n):4 for n in LEVELS}
ARMS = {"m10":"Q", "m9": "Q", "m8": "Q", "native": "B"}
SOURCES = ("m10/run.py", "m8/run.py", "m5/run.py", "m3/run.py", "m3/arms.py", "m2/run.py", "mvp.toml")
FIRST = {8: ["m9", "m10", "native", "m8"], 4: ["m10", "m8", "m9", "native"],
         6: ["native", "m9", "m8", "m10"]}


def plan(n):
    return [dict(name=f"n{n}-{label}", label=label, position=i+1)
            for i,label in enumerate(FIRST[n])]


def profiles(vm):
    rows = []
    while len(rows) < 96:
        cursor = rows[-1]["id"] if rows else 0
        reply = fleet.host.wire(vm.vsock, dict(version=1, boot_id=vm.boot,
                               action=dict(kind="profiles", after=cursor)))
        check(reply["boot_id"] == vm.boot and reply["state"] == "ok", "profile RPC failed")
        page = json.loads(reply["stdout"])
        check(len(page) <= 16 and all(p["id"] > cursor for p in page), "invalid profile page")
        rows.extend(page)
        if len(page) < 16:
            break
    return rows


def trial(args, spec):
    path = args.out/spec["name"]
    label = spec["label"]
    args.cli = getattr(args, label)
    os.environ["PAGEROOST_PERSISTENT_VSOCK"] = "true"
    for flag in ("SPREAD_VCPUS", "ALLOW_SIBLINGS", "ADAPTIVE_CPU", "ISOLATE_COLD_START"):
        os.environ.pop("PAGEROOST_"+flag, None)
    if label == "m10":
        os.environ["PAGEROOST_ISOLATE_COLD_START"] = "true"
    if label in ("m9","m10"):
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

    guest, warm = fleet.actor.guest, fleet.warm
    cold_lock = threading.Lock()

    def serial_warm(vm, index):
        with cold_lock:
            warm(vm, index)

    @contextlib.contextmanager
    def profiled(args, parent, index, arm, out):
        with guest(args, parent, index, arm, out) as vm:
            yield vm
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
    args = parser.parse_args()
    check(all(not Path(f"/srv/pageroost-m{i}").exists() for i in range(1,9)), "slot in use")
    image = args.cache/"image"
    args.out.mkdir(parents=True, exist_ok=True)
    args.cycles = CYCLES[str(args.n)]
    meta = dict(schema=10, cycles=CYCLES, seed=args.seed, limit_mib=LIMIT,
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
    check(len(set(meta["binaries"].values())) == 4, "expected independent release binaries")
    manifest = args.out/"manifest.json"
    if manifest.exists():
        check(json.loads(manifest.read_text()) == meta, "host, runner or image changed")
    else:
        with manifest.open("x") as f:
            json.dump(meta, f, indent=2)
    # A service runs one four-arm block. A failed block stays intact,
    # and only the entire block can be repeated.
    attempt = 1
    while True:
        block = args.out/f"n{args.n}-a{attempt}"
        if not block.exists():
            break
        check((block/"failed").exists() and not (block/"complete").exists(),
              "earlier block complete or interrupted without a failure record")
        attempt += 1
    block.mkdir()
    args.out = block
    for spec in plan(args.n):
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
