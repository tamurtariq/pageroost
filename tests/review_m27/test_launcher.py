"""No KVM, network, real sudo or Rust build needed."""
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest


class Launcher(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.env = dict(os.environ, HOME=tmp.name, PATH=f"{tmp.name}:/usr/bin:/bin")
        self.wrapper = self.root / "pageroost"
        shutil.copyfile(Path(__file__).resolve().parents[2] / "pageroost", self.wrapper)
        self.bin = self.root / ".cache/pageroost/m20/target/release/pageroost"
        self.bin.parent.mkdir(parents=True)
        sudo = self.root / "sudo"
        sudo.write_text("#!/bin/sh\ntouch invoked\nexit 22\n")
        sudo.chmod(0o755)
        self.git("init", "-q")

    def git(self, *args):
        return subprocess.check_output(["git", "-c", "user.name=Test", "-c",
                                        "user.email=test@example.invalid", *args],
                                       cwd=self.root, env=self.env, text=True).strip()

    def cache(self, version):
        self.bin.write_text('#!/bin/sh\nif [ "$1" = --version ]; then echo "' +
                            version + '"; else touch invoked; fi\n')
        self.bin.chmod(0o755)

    def launch(self, *args):
        return subprocess.run(["bash", self.wrapper, *args], cwd=self.root,
                              env=self.env, capture_output=True, text=True)

    def test_new_commit_refuses_previous_and_legacy_cache_before_dispatch(self):
        self.git("commit", "--allow-empty", "-qm", "first")
        old = f'pageroost 0.1.3-dev ({self.git("rev-parse", "HEAD")})'
        self.cache(old)
        self.assertEqual(self.launch("--version").stdout.strip(), old)
        self.git("commit", "--allow-empty", "-qm", "second")
        head = self.git("rev-parse", "HEAD")
        for version in [old, "pageroost 0.1.2"]:
            self.cache(version)
            for cmd in ["doctor", "serve", "create", "--version", "help"]:
                with self.subTest(cmd=cmd, version=version):
                    result = self.launch(cmd)
                    self.assertNotEqual(result.returncode, 0)
                    self.assertIn(head, result.stderr)
                    self.assertIn("./pageroost init", result.stderr)
                    self.assertFalse((self.root / "invoked").exists())
        new = f"pageroost 0.1.3-dev ({head})"
        self.cache(new)
        self.assertEqual(self.launch("--version").stdout.strip(), new)
