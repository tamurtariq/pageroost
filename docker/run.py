"""One foreground PageRoost session. Only fixed subcommands reach the supervisor."""
import os
from pathlib import Path
import signal
import socket
import subprocess
import sys
import time

CLI = "/usr/local/bin/pageroost"
CACHE = "/opt/cache"
DISK = Path("/srv/import.ext4")
NOTIFY = "/run/pageroost.sock"


def snapshot(source):
    owner = source.stat()
    # Read as the mount owner, never as container root or with inherited groups.
    with DISK.open("xb") as disk:
        subprocess.run(
            ["/usr/bin/python3", "-I", "/opt/workspace.py", str(source)],
            user=owner.st_uid or 65534, group=owner.st_gid or 65534, extra_groups=[],
            env={"PATH": "/usr/bin:/usr/sbin"}, stdout=disk, check=True, timeout=65,
        )
    if DISK.stat().st_size != 64 * 1024 * 1024:
        raise RuntimeError("incomplete workspace disk")


def run(source):
    if not Path("/dev/kvm").is_char_device():
        raise RuntimeError("KVM required. Pass --device /dev/kvm and use the documented jailer options.")
    if source == Path("/workspace") and not os.statvfs(source).f_flag & os.ST_RDONLY:
        raise RuntimeError("mount /workspace read-only")
    print("Importing trusted workspace as a non-root user", flush=True)
    snapshot(source)
    # Mirror the v0.1.1 systemd readiness contract without mounting host systemd.
    with socket.socket(socket.AF_UNIX, socket.SOCK_DGRAM) as ready:
        ready.bind(NOTIFY)
        ready.settimeout(0.2)
        env = {"PAGEROOST_MANAGED_SLOT": "m1", "PAGEROOST_WORK_DISK": str(DISK),
               "NOTIFY_SOCKET": NOTIFY, "PATH": "/usr/local/bin:/usr/bin:/usr/sbin"}
        print("Starting Firecracker", flush=True)
        vm = subprocess.Popen([CLI, "create", "app", "--cache", CACHE,
                               "--workspace", str(source)], env=env)
        try:
            end = time.monotonic() + 45
            while True:
                if vm.poll() is not None:
                    raise RuntimeError(f"supervisor exited during startup ({vm.returncode})")
                if time.monotonic() >= end:
                    raise RuntimeError("timed out waiting for the supervisor")
                try:
                    if ready.recv(128) == b"READY=1":
                        break
                except socket.timeout:
                    continue
            DISK.unlink()
            for action in ("build", "test", "stats", "destroy"):
                subprocess.run([CLI, action, "app"], check=True, timeout=45)
            if vm.wait(timeout=10) or Path("/srv/pageroost-m1").exists():
                raise RuntimeError("session cleanup failed")
        finally:
            if vm.poll() is None:
                vm.terminate()
                try:
                    vm.wait(timeout=8)
                except subprocess.TimeoutExpired:
                    vm.kill()
                    vm.wait()


def stop(signum, _frame):
    raise SystemExit(128 + signum)


if __name__ == "__main__":
    if sys.argv[1:] in (["--version"], ["-V"]):
        os.execv(CLI, [CLI, "--version"])
    if sys.argv[1:] not in (["demo"], ["check"]):
        sys.exit("Use demo for the example or check with /workspace mounted read-only.")
    signal.signal(signal.SIGTERM, stop)
    signal.signal(signal.SIGINT, stop)
    try:
        run(Path("/example" if sys.argv[1] == "demo" else "/workspace"))
    except (RuntimeError, subprocess.SubprocessError) as error:
        sys.exit(f"PageRoost: {error}")
