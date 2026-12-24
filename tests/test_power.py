import asyncio
import sys
import unittest
from pathlib import Path
from tempfile import TemporaryDirectory
from unittest.mock import AsyncMock, patch

from nightwire.config import Config
from nightwire.manager import Manager
from nightwire.power import LEASE, Power


class PowerTests(unittest.IsolatedAsyncioTestCase):
    def setUp(self):
        self.state_folder = Path(self.enterContext(TemporaryDirectory())).resolve()
        self.power = Power()
        if sys.platform != "win32":
            self.power.args = [sys.executable, "-I", "-B", "-c", LEASE]

    async def wait(self, holding):
        async with asyncio.timeout(3):
            while self.power.holding != holding:
                await asyncio.sleep(0.01)

    async def test_shared_lease_released_by_last_task_and_shutdown(self):
        p = self.power
        watcher = asyncio.create_task(p.watch())
        try:
            p.busy(1, True)
            p.busy(2, True)
            await self.wait(True)
            p.busy(1, False)
            await asyncio.sleep(0.05)
            self.assertTrue(p.holding)
            p.busy(2, False)
            await self.wait(False)
            p.busy(3, True)
            await self.wait(True)
            p.enabled = False
            p.changed.set()
            await self.wait(False)
            p.enabled = True
            p.changed.set()
            await self.wait(True)
        finally:
            watcher.cancel()
            await asyncio.gather(watcher, return_exceptions=True)
        self.assertFalse(p.holding)

    async def test_probe_releases_and_reports_failure(self):
        self.assertIn("accepted", await self.power.probe())
        self.assertFalse(self.power.holding)
        if sys.platform == "win32":
            self.enterContext(patch("nightwire.power.execution_state", side_effect=OSError))
        else:
            self.power.args = [sys.executable, "-c", "raise SystemExit(1)"]
        self.assertIn("rejected", await self.power.probe())
        self.assertIn("unavailable", self.power.status())

    @patch("sys.platform", "linux")
    def test_wsl_uses_windows_not_linux_guest(self):
        with patch("platform.release", return_value="microsoft-standard-WSL2"):
            p = Power()
        self.assertTrue(p.args[0].endswith("powershell.exe"))
        self.assertIn("SetThreadExecutionState", p.args[-1])

    async def test_real_turn_pauses_for_decision_and_releases_on_stop(self):
        root = Path(self.enterContext(TemporaryDirectory())).resolve()
        cfg = Config(1, 2, 3)
        m = Manager(cfg, self.state_folder / "db")
        self.addAsyncCleanup(m.close)
        send = AsyncMock()
        waiting = asyncio.Event()
        running = asyncio.Event()
        proceed = asyncio.Event()

        async def decision(*args):
            waiting.set()
            await proceed.wait()
            return "Yes"

        send.ask.side_effect = decision

        async def runner(*args, ask, **kwargs):
            await ask("Continue?", ["Yes"])
            running.set()
            await asyncio.Future()

        with patch("nightwire.interactive.run", side_effect=runner):
            await m.start(4, "codex", root, "first", send, mode="read")
            await asyncio.wait_for(waiting.wait(), 2)
            self.assertFalse(m.power.active)
            proceed.set()
            await asyncio.wait_for(running.wait(), 2)
            self.assertEqual(len(m.power.active), 1)
            await m.stop(4)
            self.assertFalse(m.power.active)
        m.keep_awake(False)
        await m.close()
        other = Manager(cfg, self.state_folder / "db")
        self.addAsyncCleanup(other.close)
        self.assertFalse(other.power.enabled)

    @unittest.skipIf(sys.platform == "win32", "POSIX helper")
    async def test_helper_output_is_filtered_and_diagnostics_are_fixed(self):
        p = self.power
        p.args[-1] = "print('private warning'); print(chr(0xfeff)+'ready')"
        self.assertIn("accepted", await p.probe())
        for marker, hint in [("compile-failed", "compile"), ("hold-failed", "Windows rejected")]:
            p.args[-1] = f"print('private warning'); print('{marker}')"
            result = await p.probe()
            self.assertIn(hint, result)
            self.assertNotIn("private", result + p.status())
        p.args = ["/nonexistent/private-helper"]
        self.assertIn("missing", await p.probe())
        self.assertNotIn("private", p.status())
