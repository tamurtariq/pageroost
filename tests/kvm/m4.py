"""Opt-in live gate for the M4 launcher on a trusted WSL/KVM development host."""
import argparse
import json
import os
from pathlib import Path
import selectors
import subprocess
import time

BASE = Path("/srv/pageroost-m1")


def check(condition, message):
    if not condition:
        raise RuntimeError(message)


def exercise(cli, cache):
    check(cli == cli.parent.parent/"release/pageroost", "provide the release CLI")
    check(not BASE.exists(), "m1 in use")
    env = dict(os.environ, CARGO_TARGET_DIR=str(cli.parent.parent), PAGEROOST_M3_CACHE=str(cache))

    def call(*args):
        data = subprocess.check_output([cli, *args], timeout=18, text=True)
        return json.loads(data) if data.strip() else None

    def events():
        return [json.loads(line) for line in (BASE/"policy.jsonl").read_text().splitlines()
                if line.endswith("}")]

    def tool(name, value=0):
        out = call("exec", "m1", "--tool", name, "--value", str(value))
        check(out["boot_id"] == boot and out["exit"] == 0, out)
        return out["stdout"].strip()

    owner = subprocess.Popen(["bash", "scripts/m4-session.sh", "m1"],
                             env=env, stdout=subprocess.PIPE, text=True)
    try:
        with selectors.DefaultSelector() as selector:
            selector.register(owner.stdout, selectors.EVENT_READ)
            check(selector.select(30), "startup timed out")
        info = json.loads(owner.stdout.readline())
        check(info["adaptive"] == dict(max_balloon_mib=832, idle_ms=5000), info)
        boot = info["guest"]["boot_id"]
        tool("edit", 81)
        check(tool("search") == "65536", "search failed")
        check(tool("cache") == "cached 1140850688", "cache fill failed")
        call("wait-begin", "m1", "1")
        time.sleep(3.6)
        tool("verify", 81)
        check(not any(e["event"]=="inflate" for e in events()), "inflated during short wait")

        call("wait-begin", "m1", "2")
        deadline = time.monotonic()+12
        while time.monotonic()<deadline:
            if any("reduced" in e.get("decision","") for e in events()):
                break
            time.sleep(.1)
        else:
            raise RuntimeError("no settled inflation")
        tool("build")
        check(tool("test",81) == "PASS 81", "wrong binary")
        log = events()
        start = [e for e in log if e.get("action",{}).get("kind")=="wait_begin"][-1]
        positive, = [e for e in log if e["event"]=="inflate"]
        zero, = [e for e in log if e["event"]=="zero"]
        build, = [e for e in log if e.get("action",{}).get("tool")=="build"]
        check(positive["amount"]==832 and positive["ns"]-start["ns"]>=4_998_000_000, positive)
        check(positive["ns"] < zero["ns"] <= build["dispatch_ns"] and zero["actual"]<=16,
              "unsafe wake")
        call("destroy", "m1")
        check(owner.wait(timeout=10)==0 and not BASE.exists(), "unclean teardown")
        print("M4 passed short wait, five-second gate, 832 MiB cap, verified restore and GCC test")
    finally:
        if owner.poll() is None:
            owner.terminate()
            owner.wait(timeout=15)


if __name__ == "__main__":
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("cli", type=Path)
    ap.add_argument("cache", type=Path)
    options = ap.parse_args()
    exercise(options.cli.resolve(), options.cache.resolve())
