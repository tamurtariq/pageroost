import hashlib
import io
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "crates/cli/src/vm"))
import files


class Tree:
    trees = ({"two words": b"new", "a/b": b"line\n", "empty": b"", "binary": b"\0"},
             {"two words": b"old\n", "deleted": b"gone", "a/b": b"x"})

    def inventory(self, baseline=False):
        return {name: dict(size=len(data), sha256=hashlib.sha256(data).hexdigest(),
                           executable=name == "a/b" and not baseline)
                for name, data in self.trees[baseline].items()}

    def read(self, path, baseline):
        return self.trees[baseline][path]


class Files(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)

    def test_patch_roundtrip(self):
        tree = Tree()
        (self.root / "a").mkdir()
        for path, data in tree.trees[1].items():
            (self.root / path).write_bytes(data)
        with patch("sys.stderr", new_callable=io.StringIO) as warnings:
            result = files.patch(tree)
        self.assertIn("Skipped binary", warnings.getvalue())
        subprocess.run(["git", "apply", "-"], input=result, cwd=self.root, check=True)
        self.assertFalse((self.root / "deleted").exists())
        self.assertFalse((self.root / "binary").exists())
        self.assertTrue(os.access(self.root / "a/b", os.X_OK))
        for path, data in tree.trees[0].items():
            if path != "binary":
                self.assertEqual((self.root / path).read_bytes(), data)

    def test_publication(self):
        dest = self.root / "result"
        with patch.object(os, "fsync", side_effect=OSError(28, "No space left")):
            with self.assertRaisesRegex(OSError, "No space"):
                files.publish(str(dest), b"x")
        self.assertEqual(list(self.root.iterdir()), [])
        files.publish(str(dest), b"safe")
        self.assertEqual(dest.stat().st_mode & 0o777, 0o600)
        with self.assertRaises(FileExistsError):
            files.publish(str(dest), b"overwrite")
        self.assertEqual(files.replacement(str(dest)), "safe")

    def test_links_and_special_files(self):
        src = self.root / "src"
        src.write_text("original")
        (self.root / "dir").symlink_to(self.root)
        (self.root / "link").symlink_to(src)
        os.mkfifo(self.root / "pipe")
        os.link(src, self.root / "hard")
        for name in ("dir/src", "link", "pipe", "hard", "src", "../src"):
            with self.assertRaises((OSError, ValueError)):
                files.replacement(str(self.root / name))
            with self.assertRaises((OSError, ValueError)):
                files.publish(str(self.root / name), b"x")
        self.assertEqual(src.read_text(), "original")

    def test_interrupted_transfer(self):
        class Bridge:
            stdin = io.BytesIO()
            stdout = io.BytesIO(files.frame(dict(state="ok", stderr="", stdout="00",
                                                  latest=8, boot_id="gen")) + b"\x00\x00")
        client = files.Client(dict(name="dev", generation="gen"), Bridge())
        dest = self.root / "incomplete"
        with self.assertRaisesRegex(ValueError, "lost connection"):
            files.run(dict(op="export", file="output", dest=str(dest), patch=False), client)
        self.assertFalse(dest.exists())

    def test_paths_and_bounds(self):
        for name in ("../x", "a/.GIT/config", "bad\npath", "/etc/hosts", "a//b"):
            with self.assertRaises(ValueError):
                files.validate(name)
        with self.assertRaises(ValueError):
            files.frame("a"*65536)
        for raw in (b"a"*16385, b"\0", b"\xff"):
            dest = self.root / "in"
            dest.write_bytes(raw)
            with self.assertRaises(ValueError):
                files.replacement(str(dest))
