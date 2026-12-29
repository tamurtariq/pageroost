"""Opt-in trusted M1 lifecycle checks, run on a dedicated Linux KVM host."""
import argparse
import hashlib
import json
import os
import selectors
import shutil
import signal
import socket
import subprocess
import tempfile
from pathlib import Path

BASE = Path("/srv/pageroost-m1")


def require(condition, message):
    if not condition:
        raise RuntimeError(message)


def command(*args, failure=None):
    result = subprocess.run([cli, *args], text=True, capture_output=True, timeout=35)
    if failure is not None:
        require(result.returncode and failure in result.stderr, result.stderr)
    else:
        require(result.returncode == 0, result.stderr)
    return result.stdout


def expected_failure(cache, error):
    command("smoke", "--cache", cache, failure=error)
    require(not BASE.exists(), "failed boot leaked a jail")


def image_failures():
    # All mutations apply to private copies in a new test directory.
    with tempfile.TemporaryDirectory() as temp:
        private = Path(temp)
        shutil.copytree(cache / "bin", private / "bin")
        image = private / "image"
        shutil.copytree(cache / "image", image)
        bad = image / "vmlinux"
        bad.write_bytes(b"invalid M1 kernel")
        expected_failure(private, "digest mismatch")
        sums = image / "SHA256SUMS"
        sums.write_text("".join(
            f"{hashlib.sha256((image / name).read_bytes()).hexdigest()}  {name}\n"
            for name in ("vmlinux", "rootfs.ext4", "work.ext4", "image-id")
        ))
        expected_failure(private, "failed to load ELF")


def stale():
    BASE.mkdir(mode=0o700)
    # Never remove a pre-existing path, even if it looks like an old session.
    sock = BASE / "api.sock"
    try:
        with socket.socket(socket.AF_UNIX) as s:
            s.bind(str(sock))
        command("smoke", "--cache", cache, failure="already exists")
        require(sock.is_socket(), "clobbered stale socket")
    finally:
        sock.unlink(missing_ok=True)
        BASE.rmdir()


def lifecycle(force_death):
    with subprocess.Popen([cli, "create", "--cache", cache], text=True,
                          stdout=subprocess.PIPE, stderr=subprocess.PIPE) as p:
        try:
            with selectors.DefaultSelector() as sel:
                sel.register(p.stdout, selectors.EVENT_READ)
                require(sel.select(30), "no ready record")
            record = p.stdout.readline()
            require(record, "guest did not boot")
            info = json.loads(record)
            boot = info["guest"]["boot_id"]
            pid = info["vmm_pid"]
            # The single-owner guard reserves both the jail and its CID.
            command("create", "--cache", cache, failure="already exists")
            require(json.loads(command("inspect", "m1"))["boot_id"] == boot,
                    "guest identity changed")
            if force_death:
                fd = os.pidfd_open(pid)
                try:
                    status = Path(f"/proc/{pid}/status").read_text().splitlines()
                    require(f"PPid:\t{p.pid}" in status, "not our child VMM")
                    signal.pidfd_send_signal(fd, signal.SIGKILL)
                finally:
                    os.close(fd)
            else:
                command("destroy", "m1")
            rc = p.wait(timeout=10)
            require(bool(rc) == force_death, f"unexpected owner status {rc}")
            require(not Path(f"/proc/{pid}").exists(), "VMM still present")
            require(not BASE.exists(), "leftover jail")
        finally:
            if p.poll() is None:
                p.terminate()
                p.wait(timeout=10)
            if p.returncode and not force_death:
                print(p.stderr.read())


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("cli", type=Path)
    parser.add_argument("cache", type=Path)
    opts = parser.parse_args()
    cli, cache = opts.cli.resolve(), opts.cache.resolve()
    require(os.geteuid() == 0 and not BASE.exists(), "need root and an unused M1 slot")
    stale()
    image_failures()
    command("smoke", "--cache", cache, "--boot-timeout-ms", "1", failure="guest boot timeout")
    require(not BASE.exists(), "boot timeout leaked a jail")
    lifecycle(False)
    lifecycle(True)
    print("Passed stale slot, bad checksum, invalid kernel, timeout, duplicate session, inspect, destroy and VMM death")
