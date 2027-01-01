"""Real Firecracker fault tests. Run via kvm.sh on a disposable Linux KVM host."""
import json
import errno
import ctypes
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
        # Touching 1,344 MiB can take over 10 s on nested KVM. The burst
        # fixture checks admission after release, not allocation throughput.
        budget = 45000 if case == "burst" and tool == "build" else 10000
        out = session(h, "run", id=number, tool=tool, timeout_ms=budget)
        assert out["boot_id"] == h["generation"] and out["exit"] == 0, out
        return out

    def event(name):
        print(name, flush=True)
        assert input() == "ok"

    original = job(1, "build")
    if case in ("committed", "dirsync"):
        event("postcommit")
        assert stats()["checkpointed"] and not stats()["snapshot_failed"]
        assert job(1, "build") == original
        assert job(2, "test")["stdout"].strip() == "PASS 1"
    elif case == "burst":
        assert original["stdout"].strip() == "FREED 1409286144"
        event("burst")
        wait(lambda: stats()["checkpoint_deferred"], 25)
        assert stats()["checkpoint_deferred_reason"] == "insufficient_space"
        event("free")
        wait(lambda: stats()["checkpointed"], 20)
        assert job(2, "test")["stdout"].strip() == "PASS 1"
    elif case in ("restore", "terminal", "manifest", "restart"):
        test_id = 2
        if case == "restart":
            edit = dict(op="edit", id=2, path="note", expected="missing", change={"write": "ok"})
            saved = session(h, "workspace", request=edit)
            assert saved["state"] == "ok"
            test_id = 3
        wait(lambda: stats()["checkpointed"])
        event("disconnect")
        start = time.monotonic()
        try:
            job(test_id, "test")
        except ApiError as e:
            assert str(e) == ("restore_unrecoverable" if case == "terminal" else "restore_failed"), e
        else:
            raise AssertionError("fault missed")
        assert time.monotonic() - start >= 4
        if case in ("manifest", "restart"):
            assert stats()["checkpoint_deferred_reason"] == "manifest_publication"
        event("reconnect")
        if case != "terminal":
            assert stats()["checkpointed"] and not stats()["snapshot_failed"]
            assert job(1, "build") == original
            assert not stats()["checkpoint_deferred"]
            if case == "restart":
                assert session(h, "workspace", request=edit)["stdout"] == saved["stdout"]
                read = dict(op="read", path="note", offset=0, latest=2, baseline=False)
                assert session(h, "workspace", request=read)["stdout"] == b"ok".hex()
                assert session(h, "workspace", request=dict(read, baseline=True))["state"] == "rejected"
            result = job(test_id, "test")
            assert result["stdout"].strip() == "PASS 1"
            assert job(test_id, "test") == result
            wait(lambda: stats()["checkpointed"])
            assert session(h, "status")["latest"] == test_id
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
            assert stats()["checkpoint_deferred"]
            assert stats()["checkpoint_deferred_reason"] == (
                "insufficient_space" if case == "low" else "preparation_failed")
        else:
            wait(lambda: stats()["snapshot_failed"])
        assert not stats()["checkpointed"]
        event("free")
        if case in ("low", "before"):
            wait(lambda: stats()["checkpointed"])
            assert not stats()["checkpoint_deferred"] and stats()["checkpoint_deferred_reason"] is None
        assert job(2, "test")["stdout"].strip() == "PASS 1"
        if case == "full":
            time.sleep(3)
            assert stats()["snapshot_failed"] and not stats()["checkpointed"]
    assert session(h, "destroy")["destroyed"]
    assert not call("list")


def resize(size):
    sp.run(["mount", "-o", f"remount,size={size}", "/srv"], check=True)


def fill_private_volume():
    device = sp.check_output(["findmnt", "-n", "-o", "SOURCE", "/srv"], text=True).strip()
    assert device.startswith("/dev/loop")
    backing = Path("/sys/class/block", Path(device).name, "loop/backing_file").read_text().strip()
    assert Path(backing).samefile(os.environ["PR_TEST_VOLUME"])
    assert os.statvfs("/srv").f_blocks * os.statvfs("/srv").f_frsize <= 3 * 1024**3
    with open("/srv/ballast", "xb") as out:
        offset = 0
        for size in (64 * 1024**2, 1024**2, 4096):
            while True:
                try:
                    os.posix_fallocate(out.fileno(), offset, size)
                    offset += size
                except OSError as e:
                    if e.errno != errno.ENOSPC:
                        raise
                    break
        print("private ext4 full", os.statvfs("/srv").f_bfree, "free blocks", flush=True)


def host(cli, cache, disk, case):
    assert os.getuid() == 0 and __debug__
    assert not sock.exists() and not list(Path("/srv").glob("pageroost-m*"))
    assert "review-run /run tmpfs " in Path("/proc/mounts").read_text()
    if case in ("low", "before", "full"):
        assert "review-tmp /srv tmpfs " in Path("/proc/mounts").read_text()
    cfg = dict(uid=1000, runtime="python", ttl_s=90, source_hash="fixture",
               idle_ms=1500, snapshot_ms=2200)
    if case == "burst":
        cfg.update(idle_ms=12000, snapshot_ms=14000)
    if case in ("committed", "dirsync"):
        cfg.update(snapshot_ms=3500)
    addr = "/srv/ready"
    env = dict(PATH="/usr/bin:/usr/sbin", NOTIFY_SOCKET=addr, PAGEROOST_MANAGED_SLOT="m1",
               PAGEROOST_WORK_DISK=disk, PAGEROOST_API_LEASE=json.dumps(cfg))
    stop = threading.Event()
    vsock = root / "vsock.sock"
    work = root / "work.ext4"

    def disconnect():
        import select
        while not stop.is_set():
            if not select.select([watch], [], [], .1)[0]:
                continue
            if b"vsock.sock\0" in os.read(watch, 65536):
                vsock.unlink(missing_ok=True)
                if case in ("manifest", "restart"):
                    time.sleep(.5)
                    fill_private_volume()
                if case == "terminal":
                    wait(lambda: work.stat().st_mtime_ns != stamp, 4)
                    with (root / "state").open("ab") as f:
                        f.write(b"fault")
                return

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
                        vsock.unlink(missing_ok=True)
                        libc = ctypes.CDLL(None)
                        watch = libc.inotify_init1(os.O_CLOEXEC)
                        assert watch >= 0 and libc.inotify_add_watch(watch, bytes(root), 0x100) >= 0
                        thread = threading.Thread(target=disconnect)
                        thread.start()
                    elif action == "reconnect":
                        stop.set()
                        thread.join()
                        os.close(watch)
                        assert work.stat().st_mtime_ns != stamp, "missed guest disk write"
                        if case in ("manifest", "restart"):
                            Path("/srv/ballast").unlink()
                            assert not (base / "restore.failed").exists()
                            assert not (base / "checkpoint.new").exists()
                            assert not (base / "owner.new").exists()
                            # Simulate partial writes left before either atomic rename.
                            for name in ("checkpoint.new", "owner.new"):
                                with (base / name).open("xb") as staged:
                                    staged.write(b"partial")
                            if case == "restart":
                                vm.kill()
                                vm.wait(5)
                                # Prove a damaged backing file cannot use the pending proof.
                                state = root / "state"
                                length = state.stat().st_size
                                with state.open("ab") as f:
                                    f.write(b"fault")
                                bad = sp.run([cli, "recover", "fault-test", "--resume"],
                                             capture_output=True, timeout=8)
                                assert bad.returncode and b"integrity mismatch" in bad.stderr
                                for name in ("checkpoint.new", "owner.new"):
                                    assert (base / name).read_bytes() == b"partial"
                                os.truncate(state, length)
                                vm = sp.Popen([cli, "recover", "fault-test", "--resume"],
                                              stdout=log, stderr=sp.STDOUT)
                                wait(lambda: json.loads((base / "owner.json").read_text())
                                     ["owner"]["supervisor"] == vm.pid)
                    elif action == "postcommit":
                        wait(lambda: (base / "agent.paused").exists())
                        # Target the directory barrier immediately after manifest rename.
                        fault = "delay_exit=2000ms" if case == "committed" else "error=EIO"
                        trace = Path("/run/barrier.trace")
                        tracer = sp.Popen(["strace", "-qq", "-p", str(vm.pid), "-o", trace,
                                           "-e", "trace=rename,fsync",
                                           "-e", f"inject=fsync:{fault}:when=8"])
                        wait(lambda: (base / "checkpoint.json").exists())
                        if case == "committed":
                            fill_private_volume()
                        wait(lambda: json.loads((base / "owner.json").read_text())
                             ["owner"]["vmm"] is None)
                        tracer.terminate()
                        tracer.wait(5)
                        lines = trace.read_text().splitlines()
                        pos = next(i for i, line in enumerate(lines) if "checkpoint.json" in line)
                        assert ("DELAYED" if case == "committed" else "INJECTED") in lines[pos+1]
                        if case == "committed":
                            Path("/srv/ballast").unlink()
                    elif action == "burst":
                        resize("1152M")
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
                        row = json.loads(sp.check_output([cli, "stats", "fault-test", "--json"]))
                        assert row["checkpoint_deferred"] == (case != "full")
                        if case == "low":
                            assert row["checkpoint_deferred_reason"] == "insufficient_space"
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
            print("\n".join(output.splitlines()[1:][:9]), flush=True)
            if case == "low":
                assert "insufficient checkpoint space" in output
            if case in ("manifest", "restart"):
                assert "Deferring rollback manifest publication: No space left" in output
            if case == "before":
                assert "Deferring checkpoint before capture" in output
            if case == "full":
                assert "No space left on device" in output
    assert not sock.exists() and not base.exists()
    print("PASS", case, flush=True)


def revision(cli, cache):
    import hashlib
    source = Path(cache) / "runtimes/python"
    with tempfile.TemporaryDirectory() as temp:
        profile = Path(temp) / "runtimes/python"
        image = profile / "image"
        image.mkdir(parents=True)
        (profile / "bin").symlink_to(source / "bin")
        for item in (source / "image").iterdir():
            if item.name not in ("SHA256SUMS", "source-revision", "workspace-v1"):
                (image / item.name).symlink_to(item)
        stale = b"0" * 40 + b"\n"
        (image / "source-revision").write_bytes(stale)
        sums = (source / "image/SHA256SUMS").read_text().splitlines()
        sums = [line for line in sums if not line.endswith("  source-revision")]
        sums.append(hashlib.sha256(stale).hexdigest() + "  source-revision")
        manifest = ("\n".join(sums) + "\n").encode()
        (image / "SHA256SUMS").write_bytes(manifest)
        (image / "workspace-v1").write_text(hashlib.sha256(manifest).hexdigest() + "  SHA256SUMS\n")
        for args in (["doctor", "--json"], ["create", "fault-stale", "--workspace", "examples/python"]):
            result = sp.run([cli, *args, "--runtime", "python", "--cache", temp],
                            stdout=sp.PIPE, stderr=sp.STDOUT, text=True)
            assert result.returncode != 0 and "differs from host" in result.stdout, result.stdout
    print("PASS revision", flush=True)


if __name__ == "__main__":
    if sys.argv[1] == "revision":
        revision(*sys.argv[2:])
    elif len(sys.argv) == 2:
        client(sys.argv[1])
    else:
        host(*sys.argv[1:])
