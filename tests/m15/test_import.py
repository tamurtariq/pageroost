"""No KVM or root required."""
import os
from pathlib import Path
import sys
import tempfile
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "crates/cli/src/vm"))
import workspace


class ImportTests(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.source = Path(temp.name) / "source"
        self.source.mkdir()
        self.dest = Path(temp.name) / "dest"

    def copy(self):
        return workspace.snapshot(self.source, self.dest)

    def test_plain_snapshot_with_exclusions(self):
        (self.source / "include").mkdir()
        (self.source / "include/a.h").write_bytes(b"header")
        (self.source / "main.c").write_bytes(b"before")
        for name in (".git", ".env", ".env.local", "main.o", ".ssh"):
            (self.source / name).write_bytes(b"ignored")
        self.assertEqual(self.copy(), "plain")
        (self.source / "main.c").write_bytes(b"after")
        self.assertEqual((self.dest / "main.c").read_bytes(), b"before")
        self.assertEqual((self.dest / "include/a.h").read_bytes(), b"header")
        self.assertEqual(set(os.listdir(self.dest)), {"main.c", "include"})

    def test_make_precedence(self):
        (self.source / "GNUmakefile").touch()
        (self.source / "main.c").touch()
        self.assertEqual(self.copy(), "make")

    def test_empty(self):
        with self.assertRaisesRegex(ValueError, "Makefile"):
            self.copy()

    def test_symlink(self):
        (self.source / "link").symlink_to(self.source)
        with self.assertRaisesRegex(ValueError, "links"):
            self.copy()

    def test_fifo(self):
        os.mkfifo(self.source / "fifo")
        with self.assertRaisesRegex(ValueError, "special"):
            self.copy()

    def test_hard_link(self):
        (self.source / "file").touch()
        os.link(self.source / "file", self.source / "main.c")
        with self.assertRaisesRegex(ValueError, "links"):
            self.copy()

    def test_limits(self):
        (self.source / "main.c").write_bytes(b"hello")
        with patch.object(workspace, "LIMIT", 4), self.assertRaisesRegex(ValueError, "16 MiB"):
            self.copy()
        self.dest = self.dest.with_name("next")
        with patch.object(workspace, "ENTRIES", 0), self.assertRaisesRegex(ValueError, "entries"):
            self.copy()
