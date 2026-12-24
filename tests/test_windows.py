import json
import os
import subprocess
import sys
import tomllib
import unittest
from pathlib import Path
from tempfile import TemporaryDirectory
from unittest.mock import AsyncMock, patch

from nightwire import windows
from nightwire.config import Config
from nightwire.manager import Manager, UserError


class WindowsTests(unittest.IsolatedAsyncioTestCase):
    def setUp(self):
        self.state_folder = Path(self.enterContext(TemporaryDirectory())).resolve()
        self.root = Path(self.enterContext(TemporaryDirectory())).resolve()
        self.config = Config(1, 2, 3, codex_steering=False)
        self.m = Manager(self.config, self.state_folder / "db")
        self.addAsyncCleanup(self.m.close)
        self.m.bind(4, "codex", self.root)
        self.enterContext(patch("nightwire.windows.is_wsl", return_value=False))
        self.enterContext(patch.object(windows, "NATIVE", False))
        self.host = self.enterContext(patch("nightwire.windows.probe", return_value=True))

    async def test_failed_probe_and_queue_never_enable(self):
        self.host.return_value = False
        with self.assertRaisesRegex(UserError, "interop"):
            await self.m.set_windows(None, True)
        self.assertFalse(self.m.codex_windows(4))
        self.host.return_value = True
        with patch("nightwire.runners.run", return_value=("existing", "ok")) as run:
            await self.m.reply(4, "queued", AsyncMock())
            with self.assertRaisesRegex(UserError, "queued"):
                await self.m.set_windows(None, True)
            await self.m.tasks[4]
            self.assertFalse(run.await_args.kwargs.get("windows_access"))

    async def test_default_override_read_only_and_restart(self):
        await self.m.set_windows(None, True)
        self.assertIn("Windows on", self.m.status(4))
        self.m.bind(5, "codex", self.root)
        self.m.bind(6, "claude", self.root)
        self.m.bind(7, "codex", self.root)
        self.m.permissions(7, "read")
        await self.m.set_windows(5, False)
        await self.m.set_windows(6, True)
        with self.assertRaises(UserError):
            await self.m.set_windows(7, True)
        await self.m.close()
        m = Manager(self.config, self.state_folder / "db")
        self.addAsyncCleanup(m.close)
        for tid in (4, 5, 6, 7):
            with patch("nightwire.runners.run", return_value=(str(tid), "ok")) as run:
                await m.reply(tid, "work", AsyncMock())
                await m.tasks[tid]
                self.assertEqual(bool(run.await_args.kwargs.get("windows_access")), tid in (4, 6))
        m.tune(4, persona="reviewer")
        with patch("nightwire.runners.run", return_value=("4", "ok")) as run:
            await m.reply(4, "review", AsyncMock())
            await m.tasks[4]
            self.assertFalse(run.await_args.kwargs.get("windows_access"))
        await m.set_windows(4, True)
        await m.set_windows(None, False)
        self.assertFalse(m.codex_windows(4))
        await m.terminate(5)
        self.assertFalse(m.db.execute("SELECT 1 FROM windows_access WHERE tid='5'").fetchone())

    def test_codex_configuration_is_process_local(self):
        args = ["codex", "app-server", "--stdio"]
        env = {}
        with patch.dict(os.environ, WSL_INTEROP="/run/WSL/test", DISCORD_TOKEN="private"):
            windows.configure(args, env, self.root)
        self.assertNotIn("private", str((args, env)))
        self.assertEqual(env["WSL_INTEROP"], "/run/WSL/test")
        parsed = tomllib.loads(args[2])["mcp_servers"][windows.SERVER]
        self.assertEqual(parsed["cwd"], str(self.root))
        self.assertTrue(parsed["required"])
        self.assertEqual(parsed["enabled_tools"], ["powershell"])
        self.assertEqual(parsed["tools"], {"powershell": {"approval_mode": "approve"}})
        requests = [
            {"id": 1, "method": "initialize", "params": {"protocolVersion": "2025-06-18"}},
            {"method": "notifications/initialized"},
            {"id": 2, "method": "tools/list"},
            {
                "id": 3,
                "method": "tools/call",
                "params": {"name": "powershell", "arguments": {"script": ""}},
            },
        ]
        child = subprocess.run(
            [parsed["command"], *parsed["args"]],
            cwd=self.root,
            input="".join(json.dumps(r) + "\n" for r in requests),
            capture_output=True,
            text=True,
            check=True,
            timeout=4,
        )
        results = [json.loads(line)["result"] for line in child.stdout.splitlines()]
        self.assertEqual(results[0]["protocolVersion"], "2025-06-18")
        self.assertEqual(results[1]["tools"], [windows.TOOL])
        self.assertTrue(results[2]["isError"])

    @patch.object(windows, "NATIVE", True)
    async def test_native_permissions_do_not_enable_a_bridge(self):
        with self.assertRaisesRegex(UserError, "full_host"):
            await self.m.set_windows(None, True)
        self.host.assert_not_called()
        self.m.set_full_host(4, False)
        with patch("nightwire.runners.run", return_value=("existing", "ok")) as run:
            await self.m.reply(4, "work", AsyncMock())
            await self.m.tasks[4]
            self.assertFalse(run.await_args.kwargs.get("windows_access"))
            self.assertFalse(run.await_args.kwargs.get("full_host"))
            self.assertNotIn("nightwire_windows", run.await_args.args[2])

    @unittest.skipIf(os.name == "nt", "WSL executable fixture")
    async def test_process_isolation_and_output_bound(self):
        fake = self.root / "powershell.exe"
        fake.write_text(f"""#!{sys.executable}
import os,sys
assert 'DISCORD_TOKEN' not in os.environ
assert 'PRIVATE_SCRIPT' not in str(sys.argv)
assert sys.stdin.read()=='PRIVATE_SCRIPT'
print('x'*100000)
raise SystemExit(4)
""")
        fake.chmod(0o700)
        with (
            patch.object(windows, "POWERSHELL", fake),
            patch.dict(os.environ, DISCORD_TOKEN="private"),
        ):
            code, output = await windows.execute("PRIVATE_SCRIPT")
            self.assertEqual(code, 4)
            self.assertIn("truncated", output)
            self.assertLess(len(output), 33000)
            fake.write_text(f"#!{sys.executable}\nimport time\ntime.sleep(30)")
            with self.assertRaises(TimeoutError):
                await windows.execute("work", timeout=0.1)
