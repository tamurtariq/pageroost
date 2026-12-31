"""Real Firecracker fault tests. Run via kvm.sh on a disposable Linux KVM host."""
import json
import os
from pathlib import Path
import socket
import subprocess as sp
import sys
import tempfile
import threading
import time

repo = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(repo / "examples/agent"))
from client import ApiError, call, session

base = Path("/srv/pageroost-m1")
root = base / "firecracker/m1/root"
sock = Path("/run/pageroost-api-1000/v1.sock")


def wait(check, timeout=12):
    end = time.monotonic() + timeout
    while not check():
        assert time.monotonic() < end, check
        time.sleep(.04)


def client(case):
    h, = call("list")
    assert h["name"] == "fault-test"

    def stats():
        return session(h, "stats")

    def job(number, tool):
        out = session(h, "run", id=number, tool=tool, timeout_ms=10000)
        assert out["boot_id"] == h["generation"] and out["exit"] == 0, out
        return out

    def event(name):
        print(name, flush=True)
        assert input() == "ok"

    original = job(1, "build")
    if case in ("restore", "terminal"):
        wait(lambda: stats()["checkpointed"])
        event("disconnect")
        start = time.monotonic()
        try:
            job(2, "test")
        except ApiError as e:
            assert str(e) == ("restore_failed" if case == "restore" else "restore_unrecoverable"), e
        else:
            raise AssertionError("fault missed")
        assert time.monotonic() - start >= 4
        event("reconnect")
        if case == "restore":
            assert stats()["checkpointed"] and not stats()["snapshot_failed"]
            assert job(1, "build") == original
            result = job(2, "test")
            assert result["stdout"].strip() == "PASS 1"
            assert job(2, "test") == result
            wait(lambda: stats()["checkpointed"])
            assert session(h, "status")["latest"] == 2
        else:
            assert not stats()["checkpointed"] and stats()["snapshot_failed"]
            assert stats()["state"] == call("list")[0]["state"] == "restore_unrecoverable"
            try:
                session(h, "resume")
            except ApiError as e:
                assert str(e) == "restore_unrecoverable"
            else:
                raise AssertionError("unsafe retry")
    else:
        event(case)
        if case in ("low", "before"):
            time.sleep(3)
            assert stats()["suspended"] and not stats()["snapshot_failed"]
        else:
            wait(lambda: stats()["snapshot_failed"])
        assert not stats()["checkpointed"]
        event("free")
        if case in ("low", "before"):
            wait(lambda: stats()["checkpointed"])
        assert job(2, "test")["stdout"].strip() == "PASS 1"
        if case == "full":
            time.sleep(3)
            assert stats()["snapshot_failed"] and not stats()["checkpointed"]
    assert session(h, "destroy")["destroyed"]
    assert not call("list")


def resize(size):
    sp.run(["mount", "-o", f"remount,size={size}", "/srv"], check=True)


def host(cli, cache, disk, case):
    assert os.getuid() == 0 and __debug__
    assert not sock.exists() and not list(Path("/srv").glob("pageroost-m*"))
    assert "review-run /run tmpfs " in Path("/proc/mounts").read_text()
    if case in ("low", "before", "full"):
        assert "review-tmp /srv tmpfs " in Path("/proc/mounts").read_text()
    cfg = dict(uid=1000, runtime="python", ttl_s=90, source_hash="fixture",
               idle_ms=1500, snapshot_ms=2200)
    addr = "/srv/ready"
    env = dict(PATH="/usr/bin:/usr/sbin", NOTIFY_SOCKET=addr, PAGEROOST_MANAGED_SLOT="m1",
               PAGEROOST_WORK_DISK=disk, PAGEROOST_API_LEASE=json.dumps(cfg))
    stop = threading.Event()
    vsock = root / "vsock.sock"
    work = root / "work.ext4"

    def disconnect():
        damaged = False
        while not stop.is_set():
            vsock.unlink(missing_ok=True)
            if case == "terminal" and not damaged and work.stat().st_mtime_ns != stamp:
                with (root / "state").open("ab") as f:
                    f.write(b"fault")
                damaged = True
            time.sleep(.001)

    with socket.socket(socket.AF_UNIX, socket.SOCK_DGRAM) as notify, tempfile.TemporaryFile() as log:
        notify.bind(addr)
        notify.settimeout(10)
        api = sp.Popen([cli, "serve", "--cache", cache, "--workspace-root", repo / "examples"],
                       env=dict(os.environ, SUDO_UID="1000", SUDO_GID="1000"))
        vm = sp.Popen([cli, "create", "fault-test", "--workspace", "project", "--runtime",
                       "python", "--cache", cache], env=env, stdout=log, stderr=sp.STDOUT)
        try:
            assert notify.recv(128) == b"READY=1"
            wait(sock.is_socket)
            with sp.Popen([sys.executable, "-IB", __file__, case], user=1000, group=1000,
                          extra_groups=[], stdin=sp.PIPE, stdout=sp.PIPE, text=True) as child:
                for line in child.stdout:
                    action = line.strip()
                    print(action, flush=True)
                    if action == "disconnect":
                        stamp = work.stat().st_mtime_ns
                        thread = threading.Thread(target=disconnect)
                        thread.start()
                    elif action == "reconnect":
                        stop.set()
                        thread.join()
                        assert work.stat().st_mtime_ns != stamp, "missed guest disk write"
                    elif action == "low":
                        resize("384M")
                    elif action == "before":
                        wait(lambda: (base / "agent.paused").exists())
                        (root / "api.sock").rename(root / "hidden.sock")
                    elif action == "full":
                        wait(lambda: (base / "agent.paused").exists())
                        end = time.monotonic() + 5
                        while not (root / "save-state").exists():
                            assert time.monotonic() < end
                        v = os.statvfs("/srv")
                        resize((v.f_blocks - v.f_bfree) * v.f_frsize + 8 * 1024**2)
                    elif action == "free":
                        assert not list(root.glob("save-*"))
                        assert not (base / "checkpoint.new").exists()
                        if case == "before":
                            (root / "hidden.sock").rename(root / "api.sock")
                        else:
                            resize("3G")
                    else:
                        raise AssertionError(action)
                    child.stdin.write("ok\n")
                    child.stdin.flush()
                assert child.wait(5) == 0
            assert vm.wait(10) == 0
        finally:
            stop.set()
            for proc in (api, vm):
                if proc.poll() is None:
                    proc.terminate()
                    proc.wait(15)
            log.seek(0)
            output = log.read().decode()
            print("\n".join(output.splitlines()[1:]), flush=True)
            if case == "low":
                assert "insufficient checkpoint space" in output
            if case == "before":
                assert "Deferring checkpoint before capture" in output
            if case == "full":
                assert "No space left on device" in output
    assert not sock.exists() and not base.exists()
    print("PASS", case, flush=True)


if __name__ == "__main__":
    if len(sys.argv) == 2:
        client(sys.argv[1])
    else:
        host(*sys.argv[1:])
