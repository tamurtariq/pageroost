"""Exercise the user-level installer without networking, KVM or sudo."""
import hashlib
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[2]


@unittest.skipIf(os.getuid() == 0 if hasattr(os, "getuid") else True, "normal Linux account required")
class Install(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.home = Path(tmp.name) / "user with spaces"
        self.home.mkdir()
        self.src = Path(tmp.name) / "release"
        (self.src / "libexec").mkdir(parents=True)
        self.link = self.home / ".local/bin/pageroost"
        self.dest = self.home / ".local/share/pageroost/0.2.0"
        shutil.copy(ROOT / "install.sh", self.src)
        for name in ("pageroost", "libexec/pageroost"):
            p = self.src / name
            p.write_text('#!/bin/bash\n[[ $1 == init && ! -f "$HOME/fail" ]]\n')
            p.chmod(0o755)
        self.manifest = self.src / "PACKAGE.sha256"
        self.manifest.write_text("".join(
            f"{hashlib.sha256(p.read_bytes()).hexdigest()}  {p.relative_to(self.src)}\n"
            for p in self.src.rglob("*") if p.is_file()))

    def install(self, success=True):
        result = subprocess.run(["bash", self.src / "install.sh"], cwd=self.home,
                                env=dict(os.environ, HOME=str(self.home)),
                                text=True, capture_output=True, timeout=10)
        self.assertEqual(result.returncode == 0, success, result.stderr)

    def test_install_repeat_and_corrupted_destination(self):
        (self.src / "unrelated").write_text("local data")
        self.install()
        self.assertEqual(self.link.resolve(), self.dest / "pageroost")
        self.assertFalse((self.dest / "unrelated").exists())
        self.install()
        (self.dest / "pageroost").write_text("changed")
        self.install(False)
        self.assertEqual(self.link.read_text(), "changed")

    def test_refuses_unrelated_command_and_broken_symlink(self):
        self.link.parent.mkdir(parents=True)
        self.link.write_text("other")
        self.install(False)
        self.assertEqual(self.link.read_text(), "other")
        self.link.unlink()
        self.link.symlink_to("absent")
        self.install(False)
        self.assertEqual(os.readlink(self.link), "absent")

    def test_corrupted_package_fails_before_install(self):
        (self.src / "libexec/pageroost").write_text("corrupt")
        self.install(False)
        self.assertFalse(self.dest.exists())

    def test_init_failure_is_retryable_without_activating(self):
        marker = self.home / "fail"
        marker.touch()
        self.install(False)
        self.assertFalse(self.link.is_symlink())
        marker.unlink()
        self.install()
        self.assertTrue(self.link.is_symlink())

    def test_upgrade_switches_only_after_success(self):
        self.check_upgrade("0.1.1")

    def test_upgrade_from_previous_preview(self):
        self.check_upgrade("0.1.3")

    def check_upgrade(self, version):
        old = self.dest.parent / version / "pageroost"
        old.parent.mkdir(parents=True)
        old.write_text("previous")
        self.link.parent.mkdir(parents=True)
        self.link.symlink_to(old)
        marker = self.home / "fail"
        marker.touch()
        self.install(False)
        self.assertEqual(self.link.resolve(), old)
        marker.unlink()
        self.install()
        self.assertEqual(self.link.resolve(), self.dest / "pageroost")
        self.assertEqual(old.read_text(), "previous")

    def test_direct_upgrade_from_initial_preview(self):
        old = self.dest.parent / "0.1.0/pageroost"
        old.parent.mkdir(parents=True)
        old.write_text("initial")
        self.link.parent.mkdir(parents=True)
        self.link.symlink_to(old)
        self.install()
        self.assertEqual(self.link.resolve(), self.dest / "pageroost")
        self.assertEqual(old.read_text(), "initial")

    def test_source_needs_source_launcher(self):
        self.manifest.unlink()
        self.install(False)
        self.assertFalse(self.dest.exists())
