import os
import subprocess
import unittest
from pathlib import Path
from tempfile import TemporaryDirectory
from unittest.mock import AsyncMock, patch

from nightwire import gpu


class GpuTests(unittest.IsolatedAsyncioTestCase):
    def setUp(self):
        self.root = Path(self.enterContext(TemporaryDirectory())).resolve()

    @unittest.skipIf(os.name == "nt", "WSL launcher modes")
    def test_private_worker_launch_path(self):
        env = {"PATH": "/usr/bin"}
        with patch.object(gpu, "supported", return_value=False), gpu.activate(self.root):
            gpu.configure(env)
            self.assertEqual(env, {"PATH": "/usr/bin"})
        with patch.object(gpu, "supported", return_value=True), gpu.activate(self.root):
            gpu.configure(env)
            folder, original, lib = env["PATH"].split(":")
            launcher = Path(folder) / "bwrap"
            self.assertEqual(launcher.stat().st_mode & 0o777, 0o500)
            self.assertEqual(launcher.parent.stat().st_mode & 0o777, 0o700)
            self.assertEqual(original, "/usr/bin")
            self.assertEqual(lib, "/usr/lib/wsl/lib")
        self.assertFalse(launcher.exists())
        self.assertFalse(gpu.available())

    def test_only_fixed_device_is_added(self):
        command = ["--", "bash", "-c", "echo hi", "--dev", "/dev", "--"]
        args = [
            "--new-session",
            "--die-with-parent",
            "--ro-bind",
            "/",
            "/",
            "--dev",
            "/dev",
            "--unshare-user",
            "--unshare-net",
            "--cap-drop",
            "ALL",
            *command,
        ]
        for original in [args, ["--help"], ["--version"], args[:2] + command]:
            with patch("sys.argv", ["bwrap", *original]), patch("os.execv") as run:
                exec(gpu.LAUNCHER, {})
            expected = original.copy()
            if original == args:
                expected[7:7] = ["--dev-bind-try", "/dev/dxg", "/dev/dxg"]
            run.assert_called_once_with("/usr/bin/bwrap", ["bwrap", *expected])

    @unittest.skipUnless(os.name == "nt", "Windows driver")
    async def test_native_probe(self):
        with patch.object(gpu, "windows_devices", return_value=2), gpu.activate(self.root):
            self.assertFalse(gpu.available())
            self.assertIn("2 GPU", await gpu.probe())

    @unittest.skipIf(os.name == "nt", "WSL sandbox")
    async def test_probe_uses_codex_shell_and_filters_output(self):
        proc = AsyncMock(returncode=0)
        proc.communicate.return_value = (b"2\n", None)
        with (
            patch.object(gpu, "supported", return_value=True),
            gpu.activate(self.root),
            patch("asyncio.create_subprocess_exec", return_value=proc) as spawn,
        ):
            self.assertIn("2 GPU", await gpu.probe())
            self.assertEqual(spawn.await_args.args[:2], ("codex", "sandbox"))
            self.assertIn('sandbox_mode="read-only"', spawn.await_args.args)
            self.assertEqual(
                spawn.await_args.kwargs["env"]["PATH"].split(":")[0], gpu._launcher.get()
            )
            proc.communicate.return_value = (b"private", None)
            for code, clue in [(20, "/dev/dxg"), (21, "initialization"), (1, "failed")]:
                proc.returncode = code
                message = await gpu.probe()
                self.assertIn(clue, message)
                self.assertNotIn("private", message)

    @unittest.skipUnless(
        gpu.BWRAP.is_file() and Path("/usr/bin/python3").is_file(), "requires Linux bubblewrap"
    )
    def test_real_bwrap_preserves_workspace_boundary(self):
        # Stand-in character device, independent of the host's GPU or CUDA drivers.
        fixture = gpu.LAUNCHER.replace(
            '"/dev/dxg", "/dev/dxg"', '"/dev/null", "/dev/nightwire-test"'
        )
        with (
            patch.object(gpu, "supported", return_value=True),
            patch.object(gpu, "LAUNCHER", fixture),
            gpu.activate(self.root),
        ):
            env = {"PATH": os.defpath}
            gpu.configure(env)
            work = self.root / "work"
            work.mkdir()
            for writable in (False, True):
                args = [
                    "bwrap",
                    "--as-pid-1",
                    "--new-session",
                    "--die-with-parent",
                    "--unshare-all",
                    "--ro-bind",
                    "/",
                    "/",
                    "--dev",
                    "/dev",
                    "--proc",
                    "/proc",
                ]
                if writable:
                    args.extend(["--bind", str(work), str(work)])
                args.extend(
                    [
                        "--cap-drop",
                        "ALL",
                        "--",
                        "/bin/sh",
                        "-c",
                        "test -c /dev/nightwire-test || exit 2; echo yes > result || exit 3",
                    ]
                )
                p = subprocess.run(
                    args, env=env, cwd=work, capture_output=True, text=True, timeout=5
                )
                if p.stderr.startswith("bwrap:") and (
                    "namespace" in p.stderr or "Operation not permitted" in p.stderr
                ):
                    self.skipTest("Nested namespaces unavailable")
                self.assertEqual(p.returncode, 0 if writable else 3, p.stderr)
                self.assertEqual((work / "result").exists(), writable)
