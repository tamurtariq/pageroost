"""Run matched M7 trials under the M5 memory cap and workload. Use systemd delegation."""
import argparse
import json
import os
from pathlib import Path
import platform
import sys

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from m5 import run as fleet
from m5.run import BENCH, LIMIT, LEVELS, SEEDS, check, digest, settings

ARMS = {"m7": "Q", "native": "B", "m6": "Q"}
SOURCES = ("m7/run.py", "m5/run.py", "m3/run.py", "m3/arms.py", "m2/run.py", "mvp.toml")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for arg in ("cli", "cache", "out"):
        parser.add_argument(arg, type=Path)
    parser.add_argument("n", type=int, choices=LEVELS)
    parser.add_argument("labels", nargs="+", choices=ARMS)
    parser.add_argument("--seed", type=int, choices=SEEDS, default=5)
    args = parser.parse_args()
    check(all(not Path(f"/srv/pageroost-m{i}").exists() for i in range(1,9)), "slot in use")
    image = args.cache/"image"
    args.out.mkdir(parents=True, exist_ok=True)
    check(len(set(args.labels)) == len(args.labels), "duplicate trial")
    current = args.cli
    legacy = args.cache/"pageroost-m6"
    check(digest(legacy) != digest(current), "M6 and M7 binaries must differ")
    args.cycles = 8 if args.n == 8 else 4
    manifest = dict(schema=7, cycles={"4":4, "6":4, "8":8}, seed=args.seed, limit_mib=LIMIT, interval_ms=fleet.STEP//10**6,
                    arms=ARMS, selected=settings("Q"), m6_cli=digest(legacy),
                    sources={p:digest(BENCH/p) for p in SOURCES},
                    cpu=next(line.split(":",1)[1].strip() for line in
                             Path("/proc/cpuinfo").read_text().splitlines()
                             if line.startswith("model name")),
                    cpus=len(os.sched_getaffinity(0)), kernel=platform.release(),
                    python=platform.python_version(), cli=digest(args.cli),
                    firecracker=digest(args.cache/"bin/firecracker"),
                    jailer=digest(args.cache/"bin/jailer"), fixture=digest(image/"bundle.sha256"),
                    image=(image/"SHA256SUMS").read_text(),
                    thp=Path("/sys/kernel/mm/transparent_hugepage/enabled").read_text().strip())
    path = args.out/"manifest.json"
    if path.exists():
        check(json.loads(path.read_text()) == manifest, "host, runner or image changed")
    else:
        with path.open("x") as f:
            json.dump(manifest, f, indent=2)
    for label in args.labels:
        name = f"n{args.n}-s{args.seed}-{label}"
        check(not (args.out/name).exists(), "trial already exists")
        args.cli = legacy if label == "m6" else current
        if label == "m6":
            os.environ.pop("PAGEROOST_PERSISTENT_VSOCK", None)
        else:
            os.environ["PAGEROOST_PERSISTENT_VSOCK"] = "true"
        try:
            fleet.trial(args, name, args.n, args.seed, ARMS[label])
        except BaseException as error:
            (args.out/name/"failure.json").write_text(json.dumps(dict(error=repr(error))))
            raise


if __name__ == "__main__":
    main()
