"""Run on a disposable, empty Ubuntu KVM host as root. Client runs as UID 1000."""
import hashlib
import io
import json
import os
from pathlib import Path
import shutil
import subprocess as sp
import sys
import tempfile
import time
from concurrent.futures import ThreadPoolExecutor

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "examples/agent"))
from client import ApiError, call, session
sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "crates/cli/src/vm"))
import files

cli, cache = sys.argv[1:3]
sock = Path("/run/pageroost-api-1000/v1.sock")


def wait(check):
    for _ in range(300):
        if check():
            return
        time.sleep(.1)
    raise TimeoutError(check)


def exercise():
    p = Path("project")
    p.mkdir()
    (p / "Makefile").write_text("all:\n\t@python3 build.py\ntest:\n\t@python3 check.py\n")
    (p / "build.py").write_text("""import time, sys
from pathlib import Path
assert not Path('/work/baseline').is_file()
try:
    Path('/work/baseline/input').read_bytes()
except PermissionError:
    pass
else:
    raise AssertionError('baseline visible')
time.sleep(11)
Path('out.bin').write_bytes(bytes(range(256))*256)
for f in (sys.stdout, sys.stderr):
    print('FIRST' + 'x'*12000 + 'LAST', file=f)
""")
    (p / "check.py").write_text("assert open('input').read() == 'correct'\n")
    (p / "input").write_text("old")
    (p / "obsolete").write_text("remove\n")
    shutil.copytree(p, "fresh")
    h = call("create", name="roundtrip", runtime="python", workspace="project",
             ttl_s=180, idle_ms=1000, snapshot_ms=3000)

    def command(op, *args, fail=False):
        proc = sp.run([cli, op, h["name"], "--agent", "--generation", h["generation"], *args],
                      capture_output=True, text=True, timeout=45)
        assert bool(proc.returncode) == fail, (proc.stdout, proc.stderr)
        return proc.stderr if fail else json.loads(proc.stdout)

    def edit(n, path, expect, *args, **kw):
        return command("edit-file", path, "--id", str(n), "--expect", expect, *args, **kw)

    def run(n, tool, ms=20000):
        return session(h, "run", id=n, tool=tool, timeout_ms=ms)

    try:
        (p / "input").write_text("host changed")
        try:
            session(dict(h, generation="stale"), "workspace",
                    request=dict(op="list", baseline=False, offset=0))
        except ApiError as error:
            assert "stale_generation" in str(error)
        else:
            raise AssertionError("accepted stale generation")
        old = command("files")["files"]
        sha = old["input"]["sha256"]
        assert sha == hashlib.sha256(b"old").hexdigest()
        assert run(1, "test")["exit"] != 0
        Path("fix").write_text("correct")
        edit(2, "input", "missing", "--from", "fix", fail=True)
        saved = edit(3, "input", sha, "--from", "fix")
        assert saved["sha256"] == hashlib.sha256(b"correct").hexdigest()
        wait(lambda: session(h, "stats")["checkpointed"])
        assert edit(3, "input", sha, "--from", "fix") == saved
        edit(3, "other", "missing", "--from", "fix", fail=True)
        edit(4, "added", "missing", "--from", "fix")
        edit(5, "obsolete", old["obsolete"]["sha256"], "--delete")
        assert run(6, "test")["exit"] == 0
        stale = session(h, "workspace", request=dict(op="read", path="input", baseline=False,
                                                    offset=0, latest=5))
        assert stale["state"] == "rejected"
        print("PASS isolated baseline, stale edit, checkpoint, replay, add/delete, test", flush=True)
        with ThreadPoolExecutor(1) as pool:
            future = pool.submit(run, 7, "build")
            wait(lambda: session(h, "status")["active"] == 7)
            command("export", "busy", "--file", "input", fail=True)
            edit(8, "busy", "missing", "--from", "fix", fail=True)
            session(h, "cancel", id=7)
            result = future.result()
            assert result["state"] == "cancelled", result["state"]
        start = time.monotonic()
        result = run(8, "build")
        assert result["exit"] == 0 and time.monotonic() - start >= 11, str(result)[:500]
        for stream in ("stdout", "stderr"):
            text = result[stream]
            assert "FIRST" in text and "LAST" in text and "output truncated" in text
            assert len(text.encode()) <= 4096
        print("PASS busy exclusion, cancel, 11s build, bounded stdout/stderr", flush=True)
        command("export", "artifact", "--file", "out.bin")
        assert Path("artifact").read_bytes() == bytes(range(256))*256
        command("export", "artifact", "--file", "input", fail=True)
        assert Path("artifact").stat().st_size == 65536
        command("export", "changes.patch", "--patch")
        for flags in (["--check"], []):
            sp.run(["git", "apply", *flags, "../changes.patch"], cwd="fresh", check=True)
        sp.run([sys.executable, "check.py"], cwd="fresh", check=True)
        assert not Path("fresh/obsolete").exists() and not Path("fresh/out.bin").exists()
        assert Path("fresh/added").read_text() == "correct"
        assert (p / "input").read_text() == "host changed"
        print("PASS multi-frame artifact, no overwrite, git apply and host retest", flush=True)
        def race(n):
            return sp.run([cli, "edit-file", h["name"], "race", "--agent", "--generation",
                           h["generation"], "--id", str(n), "--expect", "missing",
                           "--from", "fix"], capture_output=True, timeout=30).returncode
        with ThreadPoolExecutor(2) as pool:
            assert sum(rc == 0 for rc in pool.map(race, [9, 10])) == 1
        assert command("files")["files"]["race"]["sha256"] == saved["sha256"]
        print("PASS exactly one concurrent creator", flush=True)
    finally:
        session(h, "destroy")
    h = call("create", name="shortlease", runtime="python", workspace="project", ttl_s=4)
    assert command("files")["latest"] == 0
    assert run(1, "build")["exit"] == 0
    wait(lambda: not call("list"))
    print("PASS admitted slow job finishes across lease expiry and session retires", flush=True)
    (p / "build.py").write_text(r"""
import os
from pathlib import Path
if not Path('blob').exists():
    Path('blob').write_bytes(b'\0binary')
elif not Path('link').is_symlink():
    Path('input').write_text('supported\n')
    os.symlink('/work/baseline', 'link')
    os.mkfifo('pipe')
    Path('a').touch()
    os.link('a', 'alias')
    with open('big', 'wb') as f:
        f.truncate(16777217)
    for path in ['a"b', 'a\\b', 'a\u200bb']:
        Path(path).touch()
    for n in range(2050):
        Path('generated-%04d' % n).touch()
else:
    Path('input').unlink()
    os.symlink('blob', 'input')
""")
    h = call("create", name="outputs", runtime="python", workspace="project", ttl_s=180)
    try:
        clean = command("export", "empty.patch", "--patch")
        assert clean["reason"] == "unchanged" and not Path("empty.patch").exists()
        assert run(1, "build")["exit"] == 0
        binary = command("export", "empty.patch", "--patch")
        assert binary["status"] == "no_patch" and binary["reason"] == "all_changes_skipped"
        assert binary["skipped"] == [{"path": "blob", "reason": "binary"}]
        assert not Path("empty.patch").exists()
        assert run(2, "build")["exit"] == 0
        listing = command("files")
        skipped = {item["path"]:item["reason"] for item in listing["skipped"]}
        assert skipped["link"] == skipped["pipe"] == "unsupported_type"
        assert skipped["a"] == skipped["alias"] == "hard_link"
        assert skipped["big"] == "oversized" and "entry_limit" in skipped.values()
        for path in ['a"b', 'a\\b', 'a\u200bb']:
            assert skipped[path] == "invalid_path"
        assert listing["files"]["input"]["sha256"] == hashlib.sha256(b"supported\n").hexdigest()
        mixed = command("export", "mixed.patch", "--patch")
        assert mixed["status"] == "partial"
        assert mixed["skipped"] == listing["skipped"] + binary["skipped"]
        sp.run(["git", "apply", "--check", "../mixed.patch"], cwd=p, check=True)
        assert b"+supported\n" in Path("mixed.patch").read_bytes()
        assert run(3, "build")["exit"] == 0
        assert "baseline" in command("export", "bad.patch", "--patch", fail=True)
        assert not Path("bad.patch").exists()
        print("PASS no-patch, skipped build outputs, pagination and baseline protection", flush=True)
    finally:
        session(h, "destroy")


def standalone(root):
    env = dict(os.environ, SUDO_UID="1000", SUDO_GID="1000")
    sp.run([cli, "create", "direct", "--runtime", "python", "--cache", cache,
            "--workspace", root + "/fresh"], check=True, env=env, timeout=120)
    try:
        def bridge(generation, request):
            packet = files.frame(dict(generation=generation, request=request))
            response = sp.run([cli, "workspace-bridge", "--", "direct"], input=packet,
                              check=True, capture_output=True, timeout=10)
            return files.receive(io.BytesIO(response.stdout))

        listing = bridge(None, dict(op="list", baseline=False, offset=0))
        assert listing["state"] == "ok"
        attempt = dict(op="edit", path="blocked", id=1, expected="missing", change={"write": "bad"})
        for generation, detail in (("wrong", "stale_generation"), (None, "missing generation")):
            assert bridge(generation, attempt) == {"bridge_error": "not_sent", "detail": detail}
        assert bridge(None, dict(op="list", baseline=False, offset=0))["latest"] == 0
        print("PASS stale and missing generation explicitly not sent", flush=True)
        reply = bridge(listing["boot_id"], dict(op="edit", path="another", id=1,
                                               expected="missing", change={"write": "ok"}))
        assert reply["state"] == "ok"
        sp.run([cli, "test", "direct"], check=True, timeout=45)
        result = sp.run([cli, "build", "direct", "--timeout-ms", "20000"],
                        capture_output=True, timeout=30)
        assert result.returncode == 0 and b"LAST" in result.stderr, result.stderr[-200:]
        print("PASS standalone bridge list/edit and CLI test/slow build", flush=True)
    finally:
        sp.run([cli, "destroy", "direct"], check=True, timeout=45)


if os.getuid():
    exercise()
else:
    assert not sock.exists() and not list(Path("/srv").glob("pageroost-m*"))
    with tempfile.TemporaryDirectory(dir="/var/tmp") as root:
        os.chown(root, 1000, 1000)
        api = sp.Popen([cli, "serve", "--cache", cache, "--workspace-root", root],
                       env=dict(os.environ, SUDO_UID="1000", SUDO_GID="1000"))
        try:
            wait(sock.is_socket)
            # Packaging stages the CLI under a private directory. Only expose
            # the unprivileged client to the test UID. Root keeps using cli.
            with tempfile.TemporaryDirectory(dir="/var/tmp") as tools:
                client = Path(tools) / "pageroost"
                shutil.copyfile(cli, client)
                assert hashlib.sha256(client.read_bytes()).digest() == hashlib.sha256(Path(cli).read_bytes()).digest()
                client.chmod(0o755)
                os.chmod(tools, 0o711)
                sp.run([sys.executable, "-IB", __file__, client, cache], cwd=root, user=1000,
                       group=1000, extra_groups=[], env=dict(PATH="/usr/bin:/bin", HOME=root),
                       check=True, timeout=240)
        finally:
            api.terminate()
            api.wait(timeout=10)
        standalone(root)
    print("PASS workspace-roundtrip", flush=True)
