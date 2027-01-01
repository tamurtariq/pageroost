"""No KVM or root required."""
import errno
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

    def test_excluded_names_and_permissions(self):
        tools = self.source / "tools"
        tools.mkdir()
        for name in (".ENV", ".ENV.prod", "server.pem", "CLIENT.KEY", ".netrc",
                     ".npmrc", ".kube", ".docker", "id_ed25519", "server.p12"):
            (tools / name).write_text("private")
        main = self.source / "main.c"
        main.touch()
        main.chmod(0o755)
        self.copy()
        self.assertEqual(list((self.dest / "tools").iterdir()), [])
        self.assertEqual((self.dest / "main.c").stat().st_mode & 0o7777, 0o700)

    def test_parent_symlink_and_host_root(self):
        alias = self.source.parent / "alias"
        alias.symlink_to(self.source.parent, target_is_directory=True)
        with self.assertRaises(OSError):
            workspace.snapshot(alias / self.source.name, self.dest)
        with self.assertRaisesRegex(ValueError, "filesystem root"):
            workspace.snapshot("/", self.dest)

    def test_skipped_files_consume_scan_budget(self):
        (self.source / ".env").touch()
        with patch.object(workspace, "SCAN_LIMIT", 0), self.assertRaisesRegex(ValueError, "scan"):
            self.copy()

    def test_nested_mount_refused_even_with_same_device(self):
        (self.source / "main.c").touch()
        with patch.object(workspace, "mount_id", side_effect=[1, 2]), \
                self.assertRaisesRegex(ValueError, "nested mount"):
            self.copy()

    def test_directory_replaced_before_open(self):
        child = self.source / "subdir"
        child.mkdir()
        original = os.open

        def race(name, *args, **kwargs):
            if name == child.name:
                child.rename(self.source / "previous")
                child.mkdir()
            return original(name, *args, **kwargs)

        with patch.object(os, "open", race), self.assertRaisesRegex(ValueError, "changed"):
            self.copy()

    def test_same_size_overwrite_during_read(self):
        main = self.source / "main.c"
        main.write_bytes(b"first")
        original = open

        def race(path, *args, **kwargs):
            if str(path).startswith("/proc/self/fd/"):
                main.write_bytes(b"other")
                os.utime(main, (100, 100))
            return original(path, *args, **kwargs)

        with patch("builtins.open", race), self.assertRaisesRegex(ValueError, "changed"):
            self.copy()

    def test_control_character_in_filename(self):
        (self.source / "fake\nheader.c").touch()
        with self.assertRaisesRegex(ValueError, "control character"):
            self.copy()

    def test_baseline_independent_and_sanitized(self):
        original = self.dest.with_name("baseline")
        (self.source / "main.c").write_bytes(b"before")
        (self.source / ".env").write_text("secret")
        sub = self.source / "bin"
        sub.mkdir()
        (sub / "run").touch()
        (sub / "run").chmod(0o755)
        workspace.snapshot(self.source, self.dest, baseline=original)
        for root in (self.dest, original):
            self.assertFalse((root / ".env").exists())
            self.assertEqual((root / "bin/run").stat().st_mode & 0o7777, 0o700)
            self.assertEqual((root / "main.c").stat().st_nlink, 1)
        (self.dest / "main.c").write_bytes(b"edited")
        self.assertEqual((original / "main.c").read_bytes(), b"before")
        self.assertEqual((self.source / "main.c").read_bytes(), b"before")

    def test_sparse_image_and_fallback(self):
        with tempfile.TemporaryFile() as disk:
            disk.write(b"header")
            disk.seek(131072)
            disk.write(b"tail")
            disk.truncate(262144)
            disk.seek(0)
            expected = disk.read()
            seek = disk.seek
            def no_hole(offset, kind=os.SEEK_SET):
                if kind == os.SEEK_HOLE:
                    raise OSError(errno.EINVAL, "unsupported")
                return seek(offset, kind)
            for impl in (seek, no_hole):
                disk.seek(0)
                with patch.object(disk, "seek", impl), tempfile.TemporaryFile() as out:
                    workspace.write_image(disk, out)
                    self.assertEqual(out.tell(), len(expected))
                    out.seek(0)
                    self.assertEqual(out.read(), expected)

    def test_stream_pipe(self):
        reader, writer = os.pipe()
        with os.fdopen(reader, "rb") as source, os.fdopen(writer, "wb") as sink, tempfile.TemporaryFile() as disk:
            disk.write(b"some bytes")
            disk.seek(0)
            workspace.write_image(disk, sink)
            sink.close()
            self.assertEqual(source.read(), b"some bytes")

    def test_append_output_uses_dense_stream(self):
        with tempfile.TemporaryFile() as disk, self.dest.open("ab") as out:
            disk.seek(8192)
            disk.write(b"end")
            disk.seek(0)
            workspace.write_image(disk, out)
        self.assertEqual(self.dest.read_bytes(), bytes(8192) + b"end")
