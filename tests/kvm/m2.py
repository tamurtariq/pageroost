"""Run with the same delegated systemd wrapper as bench/m2/run.py."""
import argparse
import concurrent.futures
import json
from pathlib import Path
import struct
import subprocess
import sys
import time

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "bench/m2"))
from run import check, connect, fleet, launch, wire


def expect(outcome, state):
    check(outcome["state"] == state, outcome)
    return outcome


def active(vm, desired):
    end = time.monotonic() + 3
    while time.monotonic() < end:
        status = vm.send(kind="status")
        if status["active"] == desired:
            return
        time.sleep(.01)
    raise RuntimeError(f"expected active={desired}, saw {status}")


def balloon(vm, target):
    vm.api("PATCH", "/balloon", {"amount_mib": target})
    end = time.monotonic() + 10
    while time.monotonic() < end:
        stats = vm.api("GET", "/balloon/statistics")
        if stats["target_mib"] == target and stats["actual_mib"] == target:
            print(f"balloon target and actual = {target} MiB")
            return
        time.sleep(.05)
    raise RuntimeError(stats)


def exercise(vm, cli):
    # A corrupted or abandoned frame must not terminate PID 1.
    for prefix in [struct.pack(">I", 100) + b"{", struct.pack(">I", 65537)]:
        with connect(vm.vsock) as (sock, _):
            sock.sendall(prefix)
        vm.probe()
    first = dict(kind="exec", id=1, tool="edit", value=85, timeout_ms=10000)
    expect(wire(vm.vsock, dict(version=1, boot_id="earlier", action=first)), "stale")
    edit = expect(vm.send(**first), "exited")
    check(edit["exit"] == 0 and edit["stdout"] == "edited 85\n", edit)
    check(vm.send(**first) == edit, "replay lost original result")
    expect(vm.send(**{**first, "value": 86}), "conflict")
    expect(vm.send(**{**first, "id": 2, "timeout_ms": 10001}), "rejected")
    print("passed malformed frames, generation, deadline bounds and duplicate ID checks")

    expect(vm.send(kind="wait_begin", epoch=4), "ok")
    expect(vm.send(kind="wait_end", epoch=3), "stale")
    check(vm.send(kind="status")["waiting"] == 4, "stale wait cleared current epoch")
    expect(vm.send(kind="wait_end", epoch=4), "ok")
    expect(vm.send(kind="wait_begin", epoch=4), "rejected")
    sleep = dict(kind="exec", id=2, tool="sleep", value=4000, timeout_ms=9000)
    with concurrent.futures.ThreadPoolExecutor(1) as pool:
        result = pool.submit(vm.send, **sleep)
        active(vm, 2)
        expect(vm.send(**sleep), "busy")
        expect(vm.send(kind="wait_begin", epoch=5), "rejected")
        expect(vm.send(kind="cancel", id=2), "ok")
        killed = expect(result.result(), "cancelled")
        check(killed["signal"] == 9, killed)
    expect(vm.send(**{**sleep, "id":3, "timeout_ms":30}), "timeout")
    flood = expect(vm.send(**{**first, "id":4, "tool":"flood"}), "exited")
    check(flood["truncated"] and len(flood["stdout"]) == len(flood["stderr"]) == 4096, flood)
    print("passed wait tokens, concurrent status, cancellation, timeout and bounded output")

    abandoned = {**sleep, "id": 5, "value": 400}
    wire(vm.vsock, dict(version=1, boot_id=vm.boot, action=abandoned), disconnect=True)
    active(vm, 5)
    active(vm, None)
    check(expect(vm.send(**abandoned), "exited")["exit"] == 0, "lost terminal result")
    for i in range(6, 39):
        check(vm.send(**{**first, "id": i, "tool":"verify"})["exit"] == 0, "state lost")
    expect(vm.send(**first), "rejected")
    print("passed abandoned connection, terminal result recovery and bounded replay cache")

    def cli_json(*args):
        return json.loads(subprocess.check_output([cli, *args], text=True))
    check(cli_json("status", vm.slot)["latest"] == 38, "CLI identity mismatch")
    check(cli_json("exec", vm.slot, "--tool", "build")["exit"] == 0, "build failure")
    check(cli_json("exec", vm.slot, "--tool", "test", "--value", "85")["stdout"] == "PASS 85\n",
          "wrong compiled output")
    vm.sequence = 40
    vm.execute("burst")
    balloon(vm, 256)
    balloon(vm, 0)
    vm.execute("burst")
    vm.execute("test", 85)
    vm.execute("verify", 85)
    print("passed CLI, balloon actuation, second allocation and workspace continuity")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("cli", type=Path)
    parser.add_argument("cache", type=Path)
    args = parser.parse_args()
    with fleet() as parent, launch(args.cli, args.cache, parent, "m1", "B") as guest:
        exercise(guest, args.cli)
