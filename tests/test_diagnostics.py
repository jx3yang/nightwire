import logging
import os
import stat
import subprocess
import sys
import unittest
from pathlib import Path
from tempfile import TemporaryDirectory

from nightwire import diagnostics, private


class DiagnosticTests(unittest.TestCase):
    def setUp(self):
        self.root = Path(self.enterContext(TemporaryDirectory()))
        self.config = self.root / "config.toml"
        self.path = self.root / "logs/worker.log"

    def install(self):
        handler = diagnostics.install(self.config, "worker")
        self.assertIsNotNone(handler)
        self.addCleanup(handler.close)
        self.addCleanup(logging.getLogger().removeHandler, handler)
        return handler

    def test_private_and_rotating(self):
        handler = self.install()
        handler.maxBytes = 200
        for i in range(25):
            logging.getLogger("nightwire.recovery").warning("History check deferred (%d)", i)
        self.assertIn("deferred (24)", self.path.read_text())
        self.assertTrue(private.is_private(self.path.parent))
        if os.name != "nt":
            self.assertEqual(stat.S_IMODE(self.path.parent.stat().st_mode), 0o700)
        logs = list(self.path.parent.glob("worker.log*"))
        self.assertEqual(len(logs), 5)
        for path in logs:
            self.assertTrue(private.is_private(path))
            if os.name != "nt":
                self.assertEqual(stat.S_IMODE(path.stat().st_mode), 0o600)

    def test_no_payloads_or_session_ids(self):
        handler = self.install()

        def emit(name, msg, args=(), info=None):
            handler.handle(logging.LogRecord(name, logging.WARNING, "test.py", 9, msg, args, info))

        emit(
            "discord.gateway", "Shard ID %s has successfully RESUMED session %s.", (1, "private-id")
        )
        emit(
            "discord.gateway",
            'Shard ID %s heartbeat blocked for more than %s seconds.\n  File "/private-dir/test.py", line 12, in do_work\n private-source',
            (1, 10),
        )
        try:
            raise RuntimeError("private-token")
        except RuntimeError:
            emit(
                "asyncio", "Task exception was never retrieved\nprivate-prompt", info=sys.exc_info()
            )
        text = self.path.read_text()
        self.assertIn("session resumed", text)
        self.assertIn("heartbeat blocked", text)
        self.assertIn("test.py:12 do_work", text)
        self.assertIn("RuntimeError", text)
        self.assertIn("test_diagnostics.py:", text)
        self.assertNotIn("private", text)

    def test_symlink_refused(self):
        self.path.parent.mkdir()
        self.config.write_text("unchanged")
        if os.name == "nt":
            self.path.hardlink_to(self.config)
        else:
            self.path.symlink_to(self.config)
        self.assertIsNone(diagnostics.install(self.config, "worker"))
        self.assertEqual(self.config.read_text(), "unchanged")

    def test_failed_worker_restarts_append(self):
        for _ in range(2):
            proc = subprocess.run(
                [sys.executable, "-B", "-m", "nightwire", "run", "--config", str(self.config)],
                capture_output=True,
                timeout=10,
            )
            self.assertNotEqual(proc.returncode, 0)
        text = self.path.read_text()
        self.assertEqual(text.count("Worker starting"), 2)
        self.assertEqual(text.count("Worker failed"), 2)
        self.assertIn("FileNotFoundError", text)
        self.assertNotIn(str(self.root), text)
