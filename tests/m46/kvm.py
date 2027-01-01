"""Run as the API user with a disposable workspace root and an idle server."""
import argparse
from pathlib import Path
import sys
import tempfile

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "examples/agent"))
from client import call, session


def check(root, lean, mode):
    with tempfile.TemporaryDirectory(dir=root) as directory:
        project = Path(directory)
        skip_site = lean and mode != "override"
        (project / "test_options.py").write_text(f"""
import sys, unittest
from pathlib import Path

class Options(unittest.TestCase):
    def test_runtime(self):
        self.assertEqual(sys.flags.no_site, {int(skip_site)})
        mounts = Path('/proc/mounts').read_text().splitlines()
        options = next(m.split()[3].split(',') for m in mounts if m.split()[1] == '/work')
        self.assertIn('nosuid', options)
        self.assertEqual('noatime' in options, {lean})
        print('verified options')
""")
        if mode != "direct":
            variable = "PYTHON = python3" if mode == "override" else "PYTHON ?= python3"
            (project / "Makefile").write_text(
                variable + "\nall:\n\t@$(PYTHON) -m compileall -q .\n"
                "test:\n\t@$(PYTHON) -m unittest discover\n"
            )
        handle = call("create", name="m46-" + mode, workspace=project.name,
                      runtime="python", ttl_s=120, idle_ms=900, snapshot_ms=2200)
        try:
            for number, tool in enumerate(("build", "test"), 1):
                reply = session(handle, "run", id=number, tool=tool, timeout_ms=20000)
                assert reply["exit"] == 0, reply
            assert "verified options" in reply["stdout"], reply
            print("PASS", mode, "lean", lean)
        finally:
            session(handle, "destroy")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("root", type=Path)
    parser.add_argument("--lean", action="store_true")
    args = parser.parse_args()
    for mode in ("direct", "make", "override"):
        check(args.root, args.lean, mode)
