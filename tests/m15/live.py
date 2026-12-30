"""Opt-in WSL2/Linux KVM integration check after ./pageroost init."""
from contextlib import contextmanager
import json
from pathlib import Path
import secrets
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parents[2]


def cli(*args, ok=True, cwd=ROOT):
    result = subprocess.run([ROOT / "pageroost", *args], cwd=cwd, capture_output=True,
                            text=True, timeout=60)
    if (result.returncode == 0) != ok:
        raise RuntimeError(f"{args}: {result.stdout} {result.stderr}")
    return result.stdout if ok else result.stderr


@contextmanager
def session(source, *args):
    name = "m15-" + secrets.token_hex(5)
    cli("create", name, "--workspace", source.name, *args, cwd=source.parent)
    try:
        info = next(r for r in json.loads(cli("list", "--json")) if r["name"] == name)
        assert info["workspace"] and info["state"] == "running"
        yield name
    finally:
        cli("destroy", name)


def main():
    assert not json.loads(cli("ls", "--json")), "reserve the slots for this test"
    example = ROOT / "examples/vector"
    with session(example, "--policy", "pulse", "--persistent-vsock") as name:
        assert "src/vector.c" in cli("build", name)
        assert "PASS vector length" in cli("test", name)
        assert "src/vector.c" not in cli("build", name)
        assert "without a value" in cli("test", name, "42", ok=False)
        assert "build and test only" in cli("edit", name, "42", ok=False)
        assert not (example / "build").exists()
    print("Passed Makefile build, math library, guest tests and incremental rebuild")
    with tempfile.TemporaryDirectory() as temp:
        parent = Path(temp)
        parent.chmod(0o755)
        project = parent / "my sources"
        project.mkdir()
        code = project / "main.c"
        (project / ".env").write_text("ignored")
        (project / "helper.c").write_text("int value(void) { return 42; }")
        code.write_text('#include <stdio.h>\n#include <unistd.h>\nint value(void);\n'
                        'int main(void){printf("snapshot %d\\n",value());'
                        'return getuid()!=1000 || access(".env", F_OK)==0;}')
        with session(project) as name:
            code.write_text("int main(void) { return 7; }")
            cli("build", name)
            assert cli("test", name).strip() == "snapshot 42"
            assert not (project / ".pageroost-program").exists()
        with session(project) as name:
            cli("build", name)
            assert "exit code 7" in cli("test", name, ok=False)
        code.write_text("#error known_bad_project")
        with session(project) as name:
            assert "known_bad_project" in cli("build", name, ok=False)
        code.unlink()
        code.symlink_to("helper.c")
        assert "links" in cli("create", "bad-import", "--workspace", project, ok=False)
    assert not json.loads(cli("ls", "--json"))
    print("Passed plain C, snapshot isolation, guest UID, failed test, compile error, rejected link and cleanup")


if __name__ == "__main__":
    main()
