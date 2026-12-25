"""Offline coverage for the short-lived renderer and its durable buttons."""
import sqlite3
import unittest
from pathlib import Path
from tempfile import TemporaryDirectory
from types import SimpleNamespace
from unittest.mock import AsyncMock, patch

from nightwire import exports
from nightwire.native_output import Delivery


class DesktopButtons(unittest.IsolatedAsyncioTestCase):
    async def test_attach_checks_thread_version_and_consumes_button(self):
        root = Path(self.enterContext(TemporaryDirectory())).resolve()
        db = sqlite3.connect(":memory:")
        self.addCleanup(db.close)
        db.execute("CREATE TABLE threads(id TEXT, owner TEXT, cwd TEXT)")
        db.execute("INSERT INTO threads VALUES ('123','456',?)", (str(root),))
        delivery = Delivery(db, SimpleNamespace(owner_id=456))
        path = root / "example.md"
        path.write_text("example")
        version, _ = exports.snapshot(root, path, None)
        view = exports.Attach(delivery, 123, root, path, version)
        delivery.register(view)
        key = view.attach.custom_id
        self.assertTrue(key.startswith("nwfile:"))
        self.assertNotIn(path.name, key)
        thread = SimpleNamespace(id=123, guild=SimpleNamespace(filesize_limit=1024))
        with patch.object(exports, "upload", new_callable=AsyncMock) as upload:
            with self.assertRaises(ValueError):
                await delivery.click(SimpleNamespace(id=789), key)
            await delivery.click(thread, key)
            upload.assert_awaited_once_with(thread, [(path, b"example")])
            with self.assertRaises(ValueError):
                await delivery.click(thread, key)
            delivery.register(view)
            path.write_text("changed file")
            with self.assertRaises(OSError):
                await delivery.click(thread, view.attach.custom_id)
            db.execute("UPDATE native_buttons SET expires=0")
            with self.assertRaises(ValueError):
                await delivery.click(thread, view.attach.custom_id)
            self.assertEqual(upload.await_count, 1)
