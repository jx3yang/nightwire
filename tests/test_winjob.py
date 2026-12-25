import json
import os
import subprocess
import sys
import time
import unittest
from pathlib import Path
from tempfile import TemporaryDirectory
from unittest.mock import patch

from nightwire import runners


@unittest.skipUnless(os.name == "nt", "Windows Jobs and CLI discovery")
class WindowsTests(unittest.TestCase):
    def test_native_codex_uses_entrypoint_and_filtered_environment(self):
        folder = Path(self.enterContext(TemporaryDirectory(prefix="agent ü ")))
        paths = rf".;\\wsl.localhost\linux\bin;{folder}"
        with patch.dict(os.environ, PATH=paths, DISCORD_TOKEN="private", WSL_INTEROP="x"):
            env = runners.environment()
            self.assertIn("SYSTEMROOT", env)
            self.assertIn("USERPROFILE", env)
            self.assertNotIn("DISCORD_TOKEN", env)
            self.assertNotIn("WSL_INTEROP", env)
            self.assertEqual(env["PATH"], str(folder))
            (folder / "codex.cmd").touch()
            self.assertIsNone(runners.executable("codex"))
            binary = folder / "codex-x86_64-pc-windows-msvc.exe"
            binary.touch()
            manifest = folder / "codex-package.json"
            manifest.write_text(json.dumps({"entrypoint": binary.name}))
            self.assertEqual(runners.executable("codex"), str(binary))
            manifest.write_text(json.dumps({"entrypoint": "../untrusted.exe"}))
            self.assertIsNone(runners.executable("codex"))

    def test_launcher_preserves_streams_arguments_and_exit_code(self):
        from nightwire.winjob import Job

        program = """
import json, sys
print(json.dumps([sys.argv[1:], sys.stdin.readline().strip()]))
sys.exit(19)
"""
        args = ['a "quoted" path', "folder with spaces", "", "x&y"]
        with Job() as job:
            result = subprocess.run(
                job.agent_command([sys.executable, "-c", program, *args]),
                input="hello", capture_output=True, text=True, timeout=10,
            )
        self.assertEqual(result.returncode, 19)
        self.assertEqual(json.loads(result.stdout), [args, "hello"])

    def test_cancel_one_tree_then_worker_crash(self):
        import win32api
        import win32con
        import win32event

        root = Path(self.enterContext(TemporaryDirectory(prefix="trees ü ")))
        agent = root / "agent.py"
        agent.write_text("""
import os, subprocess, sys, time
from pathlib import Path
child = subprocess.Popen([sys.executable, "-c", "import time; time.sleep(30)"])
Path(sys.argv[1]).write_text(f"{os.getpid()} {child.pid}")
time.sleep(30)
""")
        worker = """
import os, subprocess, sys
from nightwire.winjob import Job
a, b = Job(), Job()
for job, name in [(a, "first"), (b, "second")]:
    subprocess.Popen(job.agent_command([sys.executable, sys.argv[1], name]), cwd=sys.argv[2],
                     stdin=subprocess.DEVNULL)
input()
a.close()
input()
os._exit(9)
"""
        with subprocess.Popen(
            [sys.executable, "-c", worker, str(agent), str(root)], stdin=subprocess.PIPE
        ) as owner:
            try:
                deadline = time.monotonic() + 10
                handles = []
                for name in ("first", "second"):
                    path = root / name
                    while not path.exists() or not path.stat().st_size:
                        self.assertIsNone(owner.poll())
                        self.assertLess(time.monotonic(), deadline)
                        time.sleep(0.01)
                    for pid in path.read_text().split():
                        handle = win32api.OpenProcess(win32con.SYNCHRONIZE, False, int(pid))
                        self.addCleanup(handle.Close)
                        handles.append(handle)
                self.assertEqual(len(handles), 4)
                owner.stdin.write(b"stop\n")
                owner.stdin.flush()
                for handle in handles[:2]:
                    self.assertEqual(win32event.WaitForSingleObject(handle, 5000), 0)
                for handle in handles[2:]:
                    self.assertEqual(win32event.WaitForSingleObject(handle, 0), win32event.WAIT_TIMEOUT)
                owner.stdin.write(b"crash\n")
                owner.stdin.flush()
                self.assertEqual(owner.wait(5), 9)
                for handle in handles[2:]:
                    self.assertEqual(win32event.WaitForSingleObject(handle, 5000), 0)
            finally:
                owner.stdin.close()
