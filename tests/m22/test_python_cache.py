"""Offline checks for the small, image-local CPython cache."""
import importlib.util
import marshal
from pathlib import Path
import runpy
import sys
import tempfile
import types
import unittest
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[2]
prepare = runpy.run_path(str(ROOT / "guest/python-cache.py"))["prepare"]
LIB = Path("/usr/lib/python%d.%d" % sys.version_info[:2])


class GuestCache(unittest.TestCase):
    def test_compile_staged_source_only_and_embed_guest_path(self):
        with tempfile.TemporaryDirectory() as tmp:
            lib = Path(tmp)
            source = lib / "startup_example.py"
            source.write_text("number = 42\n")
            extra = lib / "not_loaded.py"
            extra.write_text("ignored = True\n")
            module = types.SimpleNamespace(__file__=str(LIB / source.name))
            with patch.dict(sys.modules, {"startup_example": module}):
                prepare(lib)
            cached = Path(importlib.util.cache_from_source(str(source)))
            data = cached.read_bytes()
            self.assertEqual(list(lib.rglob("*.pyc")), [cached])
            self.assertEqual(data[:4], importlib.util.MAGIC_NUMBER)
            self.assertEqual(int.from_bytes(data[4:8], "little"), 1)
            self.assertEqual(data[8:16], importlib.util.source_hash(source.read_bytes()))
            self.assertEqual(marshal.loads(data[16:]).co_filename, str(LIB / source.name))
            self.assertNotIn(str(lib).encode(), data)

    def test_unrelated_interpreter_files_are_excluded(self):
        with tempfile.TemporaryDirectory() as tmp:
            lib = Path(tmp)
            (lib / "third_party.py").write_text("pass\n")
            module = types.SimpleNamespace(__file__="/tmp/third_party.py")
            with patch.dict(sys.modules, {"third_party": module}):
                prepare(lib)
            self.assertFalse(list(lib.rglob("*.pyc")))
