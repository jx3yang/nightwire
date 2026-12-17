import asyncio
import json
import os
import subprocess
import tomllib
import unittest
from contextlib import chdir
from pathlib import Path
from tempfile import TemporaryDirectory
from unittest.mock import patch

from nightwire import gpu


class GpuTests(unittest.IsolatedAsyncioTestCase):
    def setUp(self):
        self.root = Path(self.enterContext(TemporaryDirectory())).resolve()

    def test_optional_stdio_server_and_launch_permissions(self):
        for writable in (True, False):
            args = ["codex", "exec", "--sandbox", "workspace-write" if writable else "read-only"]
            with patch.object(gpu, "available", return_value=False):
                gpu.configure(args, self.root, writable)
                self.assertEqual(args[1], "exec")
            with patch.object(gpu, "available", return_value=True):
                gpu.configure(args, self.root, writable)
            config = tomllib.loads(args[2])["mcp_servers"][gpu.SERVER]
            self.assertEqual(config["enabled_tools"], ["gpu_run"])
            self.assertEqual(config["tools"], {"gpu_run": {"approval_mode": "approve"}})
            self.assertNotIn("default_tools_approval_mode", config)
            self.assertEqual(config["cwd"], str(self.root))
            self.assertEqual(config["args"][-1], "write" if writable else "read")
            requests = [
                {"id": 1, "method": "initialize"},
                {"id": 2, "method": "tools/list"},
                {
                    "id": 3,
                    "method": "tools/call",
                    "params": {
                        "name": "gpu_run",
                        "arguments": {"script": "true", "writable": True},
                    },
                },
            ]
            proc = subprocess.run(
                [config["command"], *config["args"]],
                cwd=self.root,
                input="".join(json.dumps(r) + "\n" for r in requests),
                text=True,
                capture_output=True,
                check=True,
                timeout=5,
            )
            init, listing, invalid = [
                json.loads(line)["result"] for line in proc.stdout.splitlines()
            ]
            self.assertEqual(init["serverInfo"]["name"], gpu.SERVER)
            self.assertEqual(listing["tools"], [gpu.tool(writable)])
            self.assertTrue(invalid["isError"])

    async def test_gpu_probe_does_not_expose_raw_errors(self):
        with (
            patch.object(gpu, "available", return_value=True),
            patch.object(gpu, "execute", return_value=(0, "2\n")) as call,
        ):
            self.assertIn("2 GPU", await gpu.probe())
            self.assertFalse(call.await_args.args[1])
            call.return_value = (1, "secret")
            self.assertNotIn("secret", await gpu.probe())

    async def test_output_symlink_denied(self):
        with chdir(self.root), patch.object(gpu, "available", return_value=True):
            Path(gpu.OUTPUT).symlink_to(self.root)
            with self.assertRaises(OSError):
                await gpu.execute("true", True)

    async def test_sandbox_constraints(self):
        args = gpu.command(None)
        self.assertIn("--unshare-all", args)
        self.assertNotIn("--share-net", args)
        self.assertNotIn("--bind-fd", args)
        self.assertEqual(
            args[args.index("--dev-bind") + 1 : args.index("--dev-bind") + 3], ["/dev/dxg"] * 2
        )
        self.assertNotIn("--bind", args)
        self.assertIn("--bind-fd", gpu.command(6))

    @unittest.skipUnless(gpu.BWRAP.is_file(), "requires bubblewrap")
    async def test_disposable_device_isolation(self):
        with (
            chdir(self.root),
            patch.object(gpu, "DEVICE", Path("/dev/null")),
            patch.dict(os.environ, DISCORD_TOKEN="secret"),
        ):
            (self.root / "input").write_text("data")
            code, output = await gpu.execute("cat input", False)
            if (
                code
                and output.startswith("bwrap:")
                and ("namespace" in output or "Operation not permitted" in output)
            ):
                self.skipTest("Nested namespaces unavailable")
            self.assertEqual((code, output), (0, "data"))
            code, _ = await gpu.execute(
                'test -z "$DISCORD_TOKEN" && test ! -e /output && ! touch /workspace/forbidden',
                False,
            )
            self.assertEqual(code, 0)
            code, _ = await gpu.execute("echo ok > /output/result", True)
            self.assertEqual(code, 0)
            self.assertEqual(Path(gpu.OUTPUT, "result").read_text(), "ok\n")
            with self.assertRaises(asyncio.TimeoutError):
                await gpu.execute("sleep 60", False, timeout=0.1)
