"""Opt-in integration check after preparing all five runtimes on a dedicated KVM host."""
import json
from pathlib import Path
import secrets
import subprocess
import tempfile
from contextlib import contextmanager

ROOT = Path(__file__).resolve().parents[2]


def cli(*args, ok=True):
    r = subprocess.run([ROOT / "pageroost", *args], text=True, capture_output=True, timeout=75)
    if (r.returncode == 0) != ok:
        raise RuntimeError(f"{args}: {r.stdout} {r.stderr}")
    return r.stdout + r.stderr


@contextmanager
def session(runtime, source=None):
    name = "m20-" + secrets.token_hex(5)
    args = ["--workspace", source] if source is not None else []
    cli("create", name, "--runtime", runtime, *args)
    try:
        yield name
    finally:
        cli("destroy", name)


def main():
    assert not json.loads(cli("list", "--json"))
    for runtime in ("c", "python", "cpp", "shell", "benchmark"):
        assert json.loads(cli("doctor", "--runtime", runtime, "--json"))["ok"]
    cli("create", "missing-project", "--runtime", "python", ok=False)
    cli("create", "bad-profile", "--runtime", "../c", ok=False)
    cli("create", "wrong-language", "--runtime", "c", "--workspace", ROOT / "examples/python", ok=False)
    for runtime, folder, message in [("c", "vector", "PASS vector length"),
                                     ("cpp", "cpp", "PASS C++ 42"),
                                     ("python", "python", "Ran 1 test"),
                                     ("shell", "shell", "PASS shell")]:
        source = ROOT / "examples" / folder
        with session(runtime, source) as name:
            for _ in range(2):
                cli("build", name)
                result = cli("test", name)
                assert message in result, result
        assert not any((source / item).exists() for item in
                       ("build", ".pageroost-program", "result.txt", "__pycache__"))
        print(f"Passed {runtime} build, test, replay and isolation", flush=True)
    with session("c") as name:
        cli("edit", name, "42")
        cli("build", name)
        assert "PASS 42" in cli("test", name, "42")
        for tool in ("search", "cache"):
            assert "benchmark fixture unavailable" in cli("exec", name, "--tool", tool, ok=False)
    with session("benchmark") as name:
        result = json.loads(cli("exec", name, "--tool", "search"))
        assert result["stdout"].strip() == "65536", result
    with tempfile.TemporaryDirectory() as tmp:
        project = Path(tmp)
        project.chmod(0o755)
        (project / "test_broken.py").write_text("def bad(:\n")
        with session("python", project) as name:
            cli("build", name, ok=False)
        (project / "test_broken.py").write_text(
            "import unittest\nclass Bad(unittest.TestCase):\n    def test_fail(self): self.fail('broken')\n")
        with session("python", project) as name:
            cli("build", name)
            assert "broken" in cli("test", name, ok=False)
    assert not json.loads(cli("list", "--json"))
    print("Passed runtime validation, fixture separation, Python failures and cleanup")


if __name__ == "__main__":
    main()
