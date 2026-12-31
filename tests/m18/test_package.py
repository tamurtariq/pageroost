"""Offline checks on synthetic release inputs. No host changes, VM or network."""
import hashlib
import io
from pathlib import Path
import subprocess
import sys
import tarfile
import tempfile
import unittest
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "scripts"))
import package


class Package(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.top = Path(tmp.name)
        self.tree = self.top / "tree"
        self.cache = self.top / "cache"
        self.out = self.top / "dist"
        self.out.mkdir()
        self.tools = self.tree / "libexec"
        self.tools.mkdir(parents=True)
        (self.cache / "image").mkdir(parents=True)
        for name in package.KERNEL:
            (self.cache / "image" / name).write_bytes(name.encode())
        self.source = self.cache / f"{package.LINUX}.tar.xz"
        with tarfile.open(self.source, "w:xz") as archive:
            for path in ("COPYING", "LICENSES/preferred/GPL-2.0",
                         "LICENSES/exceptions/Linux-syscall-note",
                         "Documentation/process/license-rules.rst"):
                entry = tarfile.TarInfo(f"{package.LINUX}/{path}")
                entry.size = 1
                archive.addfile(entry, io.BytesIO(b"x"))

    def test_rejects_wrong_source_and_kernel(self):
        with self.assertRaisesRegex(ValueError, "source digest"):
            package.guest_kernel(self.cache, self.tree, self.out)
        with patch.object(package, "LINUX_SHA", package.digest(self.source)):
            with self.assertRaisesRegex(ValueError, "Unverified guest kernel"):
                package.guest_kernel(self.cache, self.tree, self.out)

    def test_binary_matches_source_and_installs_without_kernel_build(self):
        pins = {k: hashlib.sha256(k.encode()).hexdigest() for k in package.KERNEL}
        with patch.object(package, "LINUX_SHA", package.digest(self.source)), \
             patch.object(package, "KERNEL", pins):
            src = package.guest_kernel(self.cache, self.tree, self.out)
        self.assertEqual(src.read_bytes(), self.source.read_bytes())
        self.assertTrue((self.tree / "third-party" / package.LINUX / "COPYING").exists())
        subprocess.run(["sha256sum", "--check", "--quiet", "kernel.sha256"],
                       cwd=self.tools, check=True)
        self.assertFalse(any(self.tools.glob("*.xz")))

    def test_generated_installer_rejects_corrupt_archive_before_extraction(self):
        archive = self.top / "input.tar.gz"
        with tarfile.open(archive, "w:gz") as tar:
            tar.add(self.source, arcname="payload")
        script = package.installer(ROOT / "scripts/get-pageroost.sh", self.out, "0.1.2", archive)
        functions, token, _ = script.read_text().rpartition('\nmain "$@"')
        self.assertTrue(token)

        def verify():
            return subprocess.run(["bash", "-c", functions + '\nfetch --archive "$1"\n'
                                   'test -s "$tmp/payload"', "test", archive],
                                  text=True, capture_output=True)

        self.assertEqual(verify().returncode, 0)
        # The archive remains extractable. Only the release digest detects this change.
        with archive.open("ab") as stream:
            stream.write(b"\\0")
        result = verify()
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("verification", result.stderr)
