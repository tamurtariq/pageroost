"""Exercise the adaptive gate with synchronized guests, outside timed trials."""
import argparse
import concurrent.futures
import contextlib
import os
from pathlib import Path
import sys
import threading

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from m2.run import check, fleet, launch
from m3.run import Managed, settings
from m10.run import profiles
from m12.analyze import lines, permits
from m13.analyze import ELASTIC, replay


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("cli", type=Path)
    parser.add_argument("cache", type=Path)
    args = parser.parse_args()
    for key in ("SPREAD_VCPUS", "PERSISTENT_VSOCK", "ALLOW_SIBLINGS",
                "LIMIT_BUILDS", "ADAPTIVE_ADMISSION"):
        os.environ["PAGEROOST_" + key] = "true"
    barrier = threading.Barrier(4, timeout=15)

    def build(vm):
        for i in range(5):
            vm.execute("edit", 500+i)
            barrier.wait()
            vm.execute("build", 500+i)
            vm.execute("test", 500+i)

    with fleet(5120) as parent, contextlib.ExitStack() as stack:
        guests = {}
        for slot in ("m1", "m2", "m3", "m4"):
            vm = stack.enter_context(launch(args.cli, args.cache, parent, slot, "B",
                                     policy="pulse", vm_type=Managed, adaptive=settings("Q")))
            vm.base = Path("/srv/pageroost-" + slot)
            check(vm.info["build_admission"] == ELASTIC, "wrong gate")
            guests[slot] = vm
        with concurrent.futures.ThreadPoolExecutor(4) as pool:
            list(pool.map(build, guests.values()))
        events, rows = {}, []
        for slot, vm in guests.items():
            for e in lines(vm.base/"policy.jsonl"):
                if e.get("admission"):
                    events[slot, e["action"]["id"]] = e
            for i, p in enumerate(profiles(vm)):
                rows.append(dict(slot=slot, id=p["id"], cold=i == 0, guest_ms=p["elapsed_us"]/1000))
        permits(events.values(), lanes=ELASTIC["elastic"]["max_lanes"])
        replay(events, rows)
        extra = sum(r["relaxed"] for r in rows)
        check(len(rows) == 20 and extra > 0, "expected at least one extra grant")
        print(f"Verified {len(rows)} builds and tests, {extra} extra grants")


if __name__ == "__main__":
    main()
