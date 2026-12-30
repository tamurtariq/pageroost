"""Opt-in KVM integration test. Run from the checkout after ./pageroost init."""
from concurrent.futures import ThreadPoolExecutor
from contextlib import ExitStack
import json
from pathlib import Path
import secrets
import subprocess


def cli(*args, ok=True):
    result = subprocess.run(["./pageroost", *args], capture_output=True, text=True, timeout=60)
    if (result.returncode == 0) != ok:
        raise RuntimeError(f"{args} returned {result.returncode}: {result.stdout} {result.stderr}")
    return result.stdout if ok else result.stderr


def main():
    assert json.loads(cli("doctor", "--json"))["ok"]
    assert json.loads(cli("list", "--json")) == [], "reserve all slots for this test"
    assert "reserved" in cli("create", "m1", ok=False)
    assert "Specify" in cli("destroy", ok=False)
    first, second = ["m14-" + secrets.token_hex(5) for _ in range(2)]
    with ExitStack() as cleanup:
        def create(name):
            extra = [] if name == first else ["--policy", "pulse", "--persistent-vsock"]
            cli("create", name, *extra)
            cleanup.callback(cli, "destroy", name)
        with ThreadPoolExecutor(2) as pool:
            list(pool.map(create, [first, second]))
        rows = json.loads(cli("ls", "--json"))
        assert {r["name"] for r in rows} == {first, second}
        assert {r["state"] for r in rows} == {"running"}
        assert len({r["slot"] for r in rows}) == len({r["boot_id"] for r in rows}) == 2
        assert "already exists" in cli("create", first, ok=False)
        for row in rows:
            name = row["name"]
            stats = json.loads(cli("stats", name, "--json"))
            assert stats["available_mib"] > 0 and stats["reporting"]
            assert stats["boot_id"] == row["boot_id"]
            assert json.loads(cli("inspect", row["slot"]))["boot_id"] == row["boot_id"]
            value = "42" if name == first else "81"
            cli("edit", name, value)
            cli("build", name)
            assert cli("test", name, value).strip() == f"PASS {value}"
            assert json.loads(cli("status",name))["latest"] == 3
        assert json.loads(cli("exec", first, "--tool", "test", "--value", "42"))["exit"] == 0
        cli("test", first, "81", ok=False)
    assert not json.loads(cli("list", "--json"))
    assert "no session" in cli("status", first, ok=False)
    assert all(not Path(f"/srv/pageroost-m{i}").exists() for i in range(1,9))
    print("Passed concurrent create, duplicate rejection, separate workspaces, stats, tool failure and cleanup")


if __name__ == "__main__":
    main()
