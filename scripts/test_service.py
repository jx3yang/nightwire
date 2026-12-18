"""Run directly from the checkout. Never contact systemd or start a real worker."""

import os
import shutil
import subprocess
import sys
import tempfile
import time
import unittest
from pathlib import Path

SOURCE = Path(__file__).resolve().parents[1]


@unittest.skipUnless(sys.platform == "linux", "Linux user services")
class ServiceTests(unittest.TestCase):
    def setUp(self):
        self.home = Path(self.enterContext(tempfile.TemporaryDirectory())).resolve()
        self.repo = self.home / "Projects/nightwire"
        self.repo.mkdir(parents=True)
        for name in ["service", "start", "nightwire.service", "status", "stop", "logs"]:
            shutil.copy2(SOURCE / name, self.repo / name, follow_symlinks=False)
        self.config = self.home / ".config/nightwire"
        self.runtime = self.config / "runtime"
        (self.runtime / "launcher").mkdir(parents=True)
        for name in ["config.toml", "token"]:
            (self.config / name).touch()
        self.unit = self.home / ".config/systemd/user/nightwire.service"
        self.calls = self.home / "calls"
        systemctl = self.home / "systemctl"
        systemctl.write_text("""#!/bin/sh
echo "$@" >> "$HOME/calls"
case "$2" in
show) exit "${BUS_ERROR:-0}" ;;
is-active) exit 3 ;;
esac
""")
        systemctl.chmod(0o700)
        self.env = dict(os.environ, HOME=str(self.home), PATH=f"{self.home}:/usr/bin:/bin")

    def command(self, *args, check=True):
        return subprocess.run(
            ["./" + args[0], *args[1:]],
            cwd=self.repo,
            env=self.env,
            check=check,
            text=True,
            capture_output=True,
            timeout=8,
        )

    def holder(self, kind):
        code = """import fcntl,time,pathlib
root=pathlib.Path.home()/'.config/nightwire/runtime'
f=(root/'supervisor.lock').open('a')
fcntl.flock(f, fcntl.LOCK_EX)
(root/'started').touch()
time.sleep(60)
"""
        if kind == "worker":
            (self.repo / "nightwire.py").write_text(code)
            args = ["-m", "nightwire", "run", "--config", str(self.config / "config.toml")]
        else:
            file = self.runtime / "launcher/supervisor.py"
            file.write_text(code)
            args = [str(file), "--source", str(self.repo if kind == "supervisor" else self.home)]
        child = subprocess.Popen(
            [sys.executable, *args], cwd=self.repo, env=self.env, start_new_session=True
        )
        self.addCleanup(child.wait)
        self.addCleanup(child.kill)
        for _ in range(150):
            if (self.runtime / "started").exists():
                return child
            time.sleep(0.02)
        self.fail("fixture process did not start")

    def test_orphan_handoff_and_commands(self):
        worker = self.holder("worker")
        self.assertIn("worker running", self.command("status").stdout)
        self.command("service", "install")
        self.assertEqual(worker.wait(2), -15)
        self.assertEqual(self.unit.read_bytes(), (SOURCE / "nightwire.service").read_bytes())
        self.command("start")
        self.command("stop")
        calls = self.calls.read_text()
        self.assertIn("--user enable nightwire.service", calls)
        self.assertEqual(calls.count("--user start nightwire.service"), 2)
        self.assertIn("--user stop nightwire.service", calls)

    def test_unit_launches_supervisor_without_recursing(self):
        self.command("service", "install")
        executable = self.repo / ".venv/bin"
        executable.mkdir(parents=True)
        (executable / "python").symlink_to(sys.executable)
        (executable / "nightwire").symlink_to(sys.executable)
        (self.runtime / "launcher/supervisor.py").write_text("print('launcher started')")
        entry = next(
            line for line in self.unit.read_text().splitlines() if line.startswith("ExecStart=")
        )
        self.assertEqual(entry, "ExecStart=%h/Projects/nightwire/start --foreground")
        self.assertIn("launcher started", self.command("start", "--foreground").stdout)

    def test_launcher_and_repeat_stop(self):
        child = self.holder("supervisor")
        self.command("stop")
        self.assertEqual(child.wait(2), -15)
        self.command("stop")

    def test_unknown_holder_left_alone(self):
        child = self.holder("unknown")
        self.assertNotEqual(self.command("stop", check=False).returncode, 0)
        self.assertIsNone(child.poll())

    def test_bus_failure_leaves_worker_alone(self):
        child = self.holder("worker")
        self.env["BUS_ERROR"] = "1"
        self.assertNotEqual(self.command("service", "install", check=False).returncode, 0)
        self.assertFalse(self.unit.exists())
        self.assertIsNone(child.poll())


if __name__ == "__main__":
    unittest.main()
