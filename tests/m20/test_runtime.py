"""Runtime selection and bounded snapshot checks. No KVM required."""
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "crates/cli/src/vm"))
import workspace


class RuntimeTests(unittest.TestCase):
    def mode(self, runtime, *names):
        with tempfile.TemporaryDirectory() as tmp:
            src = Path(tmp) / "src"
            src.mkdir()
            for name in names:
                (src / name).touch()
            return workspace.snapshot(src, Path(tmp) / "dest", runtime)

    def test_make_wins_for_all_runtimes(self):
        for runtime in ("c", "cpp", "python", "shell", "benchmark"):
            with self.subTest(runtime=runtime):
                self.assertEqual(self.mode(runtime, "main.py", "main.c", "Makefile"), "make")

    def test_cpp_extensions(self):
        for ext in ("cc", "cpp", "cxx"):
            self.assertEqual(self.mode("cpp", f"main.{ext}"), "cpp")
        self.assertEqual(self.mode("cpp", "main.c"), "plain")

    def test_profiles_are_not_inferred_from_unrelated_files(self):
        for runtime, name in (("python", "a.c"), ("c", "a.py"), ("shell", "a.cc"),
                              ("cpp", "a.py"), ("benchmark", "a.cpp")):
            with self.subTest(runtime=runtime):
                with self.assertRaisesRegex(ValueError, "Makefile"):
                    self.mode(runtime, name)

    def test_examples_match_runtime(self):
        for runtime, name, mode in (("c", "vector", "make"), ("python", "python", "python"),
                                    ("cpp", "cpp", "cpp"), ("shell", "shell", "make")):
            with tempfile.TemporaryDirectory() as tmp:
                self.assertEqual(workspace.snapshot(ROOT / "examples" / name,
                                                    Path(tmp) / "dest", runtime), mode)

    def test_invalid_runtime_precedes_image_creation(self):
        with tempfile.TemporaryDirectory() as tmp:
            result = subprocess.run(["bash", ROOT / "guest/build.sh", "--root-only"],
                                    text=True, capture_output=True,
                                    env={"PAGEROOST_CACHE": tmp, "PAGEROOST_RUNTIME": "../cpp",
                                         "PATH": "/usr/bin:/bin"})
            self.assertEqual(result.returncode, 2)
            self.assertIn("Unsupported runtime", result.stderr)
            self.assertFalse((Path(tmp) / "image/rootfs.ext4").exists())

    def test_failed_rebuild_keeps_previous_image(self):
        with tempfile.TemporaryDirectory() as tmp:
            cache = Path(tmp)
            image = cache / "image"
            image.mkdir()
            for name in ("rootfs.ext4", "runtime", "SHA256SUMS", "workspace-v1"):
                (image / name).write_bytes(b"old")
            # Missing release files must fail before replacing old disks.
            script = cache / "guest/build.sh"
            script.parent.mkdir()
            script.write_bytes((ROOT / "guest/build.sh").read_bytes())
            r = subprocess.run(["bash", script, "--packaged"],
                               capture_output=True, env={"PAGEROOST_CACHE": tmp, "PATH": "/usr/bin:/bin"})
            self.assertNotEqual(r.returncode, 0)
            for name in ("rootfs.ext4", "runtime", "SHA256SUMS", "workspace-v1"):
                self.assertEqual((image / name).read_bytes(), b"old")
