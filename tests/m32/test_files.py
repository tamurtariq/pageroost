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
    def __init__(self):
        self.skipped = []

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
        self.assertEqual(tree.skipped, [{"path": "binary", "reason": "binary"}])
        subprocess.run(["git", "apply", "-"], input=result, cwd=self.root, check=True)
        self.assertFalse((self.root / "deleted").exists())
        self.assertFalse((self.root / "binary").exists())
        self.assertTrue(os.access(self.root / "a/b", os.X_OK))
        for path, data in tree.trees[0].items():
            if path != "binary":
                self.assertEqual((self.root / path).read_bytes(), data)

    def test_no_patch_never_publishes(self):
        dest = self.root / "changes"
        for new, reason in (({}, "unchanged"), ({"out": b"\xff"}, "all_changes_skipped")):
            tree = Tree()
            tree.trees = (new, {})
            with patch("sys.stderr", new_callable=io.StringIO):
                result = files.run(dict(op="export", dest=str(dest), patch=True), tree)
            self.assertEqual(result["status"], "no_patch")
            self.assertEqual(result["reason"], reason)
            self.assertEqual(len(result["skipped"]), len(new))
            self.assertFalse(dest.exists())

    def test_skipped_original_or_parent_is_never_a_deletion(self):
        for name in ("a", "a/b"):
            tree = Tree()
            tree.trees = ({}, {"a/b": b"keep"})
            tree.skipped = [dict(path=name, reason="unsupported_type")]
            with self.assertRaisesRegex(ValueError, "baseline"):
                files.patch(tree)

    def test_skips_advance_page_cursor(self):
        client = files.Client(dict(name="dev", generation="g"))
        pages = ['[{"path":"x","reason":"hard_link"}]', '[["a",0,false,"sha"]]', '[]']
        with patch.object(client, "request", side_effect=pages) as request:
            self.assertEqual(list(client.inventory()), ["a"])
            self.assertEqual([c.kwargs["offset"] for c in request.call_args_list], [0, 1, 2])
            self.assertEqual(client.skipped, [dict(path="x", reason="hard_link")])

    def test_bridge_dispositions(self):
        for code in ("not_sent", "outcome_unknown"):
            class Bridge:
                stdin = io.BytesIO()
                stdout = io.BytesIO(files.frame(dict(bridge_error=code, detail="failure")))
            client = files.Client(dict(name="dev", generation="g"), Bridge())
            with self.assertRaisesRegex(ValueError, code + ": failure"):
                client.request("edit", id=1)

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
