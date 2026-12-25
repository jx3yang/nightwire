"""Offline verification of the migration path used by legacy Windows launchers."""

import hashlib
import json
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

from nightwire import native_boot as boot


class NativeBootTests(unittest.TestCase):
    def setUp(self):
        self.source = Path(self.enterContext(tempfile.TemporaryDirectory())).resolve()
        self.release = self.source / "release"
        self.release.mkdir()
        self.marker = self.release / "release.json"
        self.marker.write_text(json.dumps(dict(mode="local")))
        self.exe = b"Synthetic worker"
        self.checksum = hashlib.sha256(self.exe).hexdigest()
        self.cache = self.source / boot.CACHE / f"{self.checksum}.exe"
        for name in ("Cargo.toml", "Cargo.lock", "worker/Cargo.toml", "worker/src/main.rs"):
            boot.publish(self.source / "native" / name, b"placeholder\r\n")
        self.digest = boot.digest(boot.local_files(self.source))

    def select(self):
        return boot.select_worker(self.source, self.release, self.digest, self.checksum)

    def test_no_native_cache_retains_python(self):
        self.assertIsNone(self.select())

    def test_local_artifact_and_restart(self):
        boot.publish(self.cache, self.exe)
        self.assertEqual(self.select().read_bytes(), self.exe)
        self.cache.unlink()
        self.assertEqual(self.select().read_bytes(), self.exe)
        (self.release / boot.BIN).write_bytes(b"wrong")
        with self.assertRaises(ValueError):
            self.select()

    def test_reject_stale_inputs_and_changed_worker(self):
        boot.publish(self.cache, b"wrong")
        with self.assertRaises(ValueError):
            self.select()
        boot.publish(self.cache, self.exe)
        (self.source / "native/worker/src/main.rs").write_bytes(b"stale")
        with self.assertRaises(ValueError):
            self.select()
        self.assertFalse((self.release / boot.BIN).exists())

    def test_remote_reads_only_selected_revision(self):
        boot.publish(self.cache, self.exe)
        commit = "1" * 40
        self.marker.write_text(json.dumps(dict(mode="remote", commit=commit)))
        git_tree = [(name, b"placeholder\n") for name, _ in boot.local_files(self.source)]
        (self.source / "native/worker/src/main.rs").write_bytes(b"unrelated checkout")
        with patch.object(boot, "git_files", return_value=git_tree) as files:
            self.assertEqual(self.select().read_bytes(), self.exe)
            files.assert_called_once_with(self.source, commit)
