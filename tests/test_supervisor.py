"""Use real worker processes, synthetic releases and a temporary control directory."""

import venv
import json
import os
import subprocess
import sys
import tempfile
import time
import unittest
from pathlib import Path

from supervisor import Supervisor, lock_file, request_from

WORKER = """
import json, os, time
from pathlib import Path

control = Path(os.environ['NIGHTWIRE_CONTROL'])
home = control.parent.parent
action = (home / 'actions').read_text().splitlines()
next_action = action.pop(0) if action else 'exit'
(home / 'actions').write_text('\\n'.join(action))
notice = control / 'notice.json'
with (home / 'events').open('a') as stream:
    event = dict(release=os.environ['NIGHTWIRE_RELEASE'], prior=os.getenv('NIGHTWIRE_PREVIOUS'),
        trial=os.getenv('NIGHTWIRE_TRIAL'), control=str(control), pid=os.getpid(),
        notice=json.loads(notice.read_text()) if notice.exists() else None)
    stream.write(json.dumps(event) + '\\n')
if next_action == 'denied':
    (control.parent / 'last-trial.json').write_text(json.dumps(dict(
        phase="command sync",release=os.environ['NIGHTWIRE_RELEASE'],failure="HTTP 403")))
    raise SystemExit(1)
if next_action == 'offline':
    raise SystemExit(76)
if next_action == 'crash':
    raise SystemExit(1)
if next_action == 'stall':
    time.sleep(60)
(control / 'ready').touch()
for _ in range(1000):
    if (control / 'accepted').exists():
        break
    time.sleep(.01)
else:
    raise SystemExit(2)
if next_action == 'before_ack':
    raise SystemExit(1)
notice.unlink(missing_ok=True)
if next_action == 'stop':
    (control.parent / 'stop').touch()
    for _ in range(300):
        if (control / 'stop').exists():
            (home / 'stopped').touch()
            raise SystemExit(0)
        time.sleep(.01)
    raise SystemExit(1)
if next_action == 'exit':
    raise SystemExit(0)
if next_action == 'die':
    raise SystemExit(1)
request = dict(action=next_action,channel_id=12,guild_id=14,owner_id=16)
(control / 'request.json').write_text(json.dumps(request))
raise SystemExit(75)
"""


def assert_stopped(test, pid):
    if os.name == "nt":
        import win32api
        import win32event

        try:
            handle = win32api.OpenProcess(0x100000, False, pid)
        except win32api.error as exc:
            test.assertEqual(exc.winerror, 87)
        else:
            test.assertEqual(win32event.WaitForSingleObject(handle, 3000), 0)
            handle.Close()
    else:
        with test.assertRaises(ProcessLookupError):
            os.kill(pid, 0)


class SupervisorTests(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.config = self.root / "config.toml"
        self.s = Supervisor(
            self.root,
            self.config,
            builder=self.build,
            interval=0.004,
            startup=1.5,
            probation=0.01,
            backoff=0,
            max_failures=4,
        )
        self.s.releases.mkdir(parents=True)
        self.modes = []
        self.initial = self.build(self.root, self.s.releases, "local")
        self.s.current = self.initial.name
        self.s.save()
        self.modes.clear()

    def build(self, source, releases, mode):
        folder = releases / f"{mode}-{len(self.modes) + 1}"
        if folder.exists():
            folder = releases / f"{mode}-replacement"
        self.modes.append(mode)
        if os.name == "nt":
            venv.EnvBuilder().create(folder / ".venv")
        else:
            (folder / ".venv/bin").mkdir(parents=True)
            (folder / ".venv/bin/python").symlink_to(sys.executable)
        pkg = folder / "nightwire"
        pkg.mkdir()
        (pkg / "__init__.py").touch()
        (pkg / "__main__.py").write_text(WORKER)
        return folder

    def events(self):
        return [json.loads(row) for row in (self.root / "events").read_text().splitlines()]

    def run_actions(self, *actions, expected=0):
        (self.root / "actions").write_text("\n".join(actions))
        with self.assertLogs("nightwire.supervisor", level="INFO"):
            self.assertEqual(self.s.run(), expected)
        rows = self.events()
        self.assertEqual(len({row["control"] for row in rows}), len(rows))
        self.assertFalse(any(Path(row["control"]).exists() for row in rows))
        return rows

    @unittest.skipUnless(os.name == "nt", "Windows shutdown")
    def test_stop_marker_allows_graceful_exit_without_restart(self):
        self.assertEqual(len(self.run_actions("stop")), 1)
        self.assertTrue((self.root / "stopped").exists())

    def test_restart_local_remote_rollback(self):
        rows = self.run_actions("restart", "local", "update", "rollback", "exit")
        self.assertEqual(self.modes, ["local", "remote"])
        self.assertEqual(rows[0]["release"], rows[1]["release"])
        self.assertEqual(rows[2]["release"], rows[-1]["release"])
        self.assertEqual(rows[-1]["prior"], rows[3]["release"])
        self.assertIsNone(rows[1]["trial"])
        self.assertEqual(rows[2]["trial"], "1")
        self.assertEqual(
            rows[-1]["notice"],
            dict(action="rollback", outcome="success", owner_id=16, guild_id=14, channel_id=12),
        )
        self.assertEqual(self.s.previous, rows[3]["release"])
        self.assertEqual(json.loads(self.s.state.read_text())["current"], self.s.current)

    def test_notice_survives_failed_delivery(self):
        rows = self.run_actions("restart", "before_ack", "exit")
        self.assertEqual(rows[1]["notice"], rows[2]["notice"])
        self.assertIsNone(json.loads(self.s.state.read_text())["pending"])

    def test_rollback_explains_failed_stage(self):
        rows = self.run_actions("local", "denied", "exit")
        self.assertIn("command sync", rows[-1]["notice"]["reason"])
        self.assertIn("HTTP 403", rows[-1]["notice"]["reason"])

    def test_failure_before_ready(self):
        rows = self.run_actions("update", "crash", "exit")
        self.assertEqual(rows[-1]["release"], rows[0]["release"])
        self.assertEqual(rows[-1]["notice"]["outcome"], "rollback")
        self.assertEqual(rows[-1]["notice"]["channel_id"], 12)

    def test_timeout(self):
        self.s.startup = 0.4
        rows = self.run_actions("local", "stall", "exit")
        self.assertEqual(rows[-1]["notice"]["outcome"], "rollback")
        assert_stopped(self, rows[1]["pid"])

    def test_early_crashes_restore_previous_once(self):
        rows = self.run_actions("update", "die", "die", "exit")
        self.assertEqual(rows[-1]["release"], rows[0]["release"])
        self.assertEqual(rows[-1]["notice"]["outcome"], "rollback")

    def test_trial_retries_transient_failure_without_rebuilding(self):
        rows = self.run_actions("local", "offline", "exit")
        self.assertEqual(self.modes, ["local"])
        self.assertEqual(rows[1]["release"], rows[2]["release"])
        self.assertEqual(rows[2]["notice"]["outcome"], "success")

    def test_trial_rolls_back_after_bounded_outage(self):
        rows = self.run_actions("local", "offline", "offline", "exit")
        self.assertEqual(rows[-1]["release"], rows[0]["release"])
        self.assertIn("connection retries exhausted", rows[-1]["notice"]["reason"])

    def test_offline_retries_outlast_crash_budget(self):
        rows = self.run_actions(*(["offline"] * 6), "exit")
        self.assertEqual(len(rows), 7)
        self.assertEqual({row["release"] for row in rows}, {self.initial.name})

    def test_crash_budget_and_cold_start(self):
        self.s.state.unlink()
        self.s.current = None
        rows = self.run_actions("crash", "crash", "crash", "crash", expected=1)
        self.assertEqual(len(rows), 4)
        self.assertEqual(rows[1]["notice"], dict(action="recovery", outcome="success"))
        self.assertFalse(self.s.state.exists())

    def test_failed_build_keeps_known_good(self):
        def fail(*args):
            raise RuntimeError("private text")

        self.s.builder = fail
        rows = self.run_actions("update", "rollback", "exit")
        for row in rows[1:]:
            self.assertEqual(row["release"], self.initial.name)
            self.assertEqual(row["notice"]["outcome"], "failed")
            self.assertNotIn("private text", str(row))

    def test_lock_and_invalid_request(self):
        with (self.s.runtime / "supervisor.lock").open("a") as fd:
            lock_file(fd)
            with self.assertLogs("nightwire.supervisor", level="ERROR"):
                self.assertEqual(self.s.run(), 1)
        for invalid in [
            "{",
            "[]",
            '{"action":"update"}',
            '{"action":"shell","owner_id":1,"guild_id":1,"channel_id":1}',
        ]:
            (self.root / "request.json").write_text(invalid)
            self.assertIsNone(request_from(self.root))
        with self.assertRaises(ValueError):
            self.s.validate("../tmp")

    def test_prune_known_releases_only(self):
        unknown = self.s.releases / "unknown"
        unknown.mkdir()
        folders = []
        for index in range(6):
            folder = self.s.releases / f"local-0123456789-abcdef123456-{index:06x}"
            folder.mkdir()
            (folder / "release.json").write_text("{}")
            if index == 1:
                (folder / "release.json").chmod(0o400)
            self.s.remember(folder.name)
            folders.append(folder)
            if index == 0:
                (folder / "release.json").write_text("changed")
        self.assertTrue(unknown.exists())
        self.assertTrue(folders[0].exists())
        self.assertFalse(folders[1].exists())
        self.assertTrue(all(path.exists() for path in folders[-3:]))

    def test_supervisor_termination_reaps_worker(self):
        (self.root / "actions").write_text("stall")
        args = [
            sys.executable,
            str(Path(__file__).resolve().parents[1] / "supervisor.py"),
            "--config",
            str(self.config),
        ]
        proc = subprocess.Popen(args, stderr=subprocess.DEVNULL)
        try:
            for _ in range(250):
                if (self.root / "events").is_file() and (self.root / "events").stat().st_size:
                    break
                time.sleep(0.01)
            pid = self.events()[0]["pid"]
            proc.terminate()
            code = proc.wait(timeout=4)
            if os.name == "nt":
                self.assertNotEqual(code, 0)
            else:
                self.assertEqual(code, 0)
            log = (self.config.parent / "logs/supervisor.log").read_text()
            self.assertIn("Starting release", log)
            if os.name != "nt":
                self.assertIn("Supervisor stopped by signal", log)
            assert_stopped(self, pid)
        finally:
            if proc.poll() is None:
                proc.kill()
                proc.wait()

    def test_windows_watchdog(self):
        if not (Path(__file__).resolve().parents[1] / "windows_watch.py").exists():
            self.skipTest("The installer stays outside release snapshots")
        from windows_watch import watch

        log = self.root / "attempts"
        stop = self.root / "stop"
        script = self.root / "fake.py"
        command = [sys.executable, str(script), str(log)]
        script.write_text(
            "import pathlib, sys\np = pathlib.Path(sys.argv[1])\n"
            "with p.open('a') as f: f.write('x')\n"
            "sys.exit(0 if p.read_text() == 'xx' else 1)\n"
        )
        self.assertEqual(watch(command, stop, (0, 0)), 0)
        self.assertEqual(log.read_text(), "xx")
        self.assertEqual(watch(command, stop, (0, 0)), 1)
        self.assertEqual(log.read_text(), "xxxxx")
        stop.touch()
        self.assertEqual(watch(command, stop, (0,)), 0)
        self.assertEqual(log.read_text(), "xxxxxx")

    @unittest.skipUnless(os.name == "nt", "Windows bootstrap")
    def test_windows_bootstrap_with_fake_worker(self):
        # Exercise the exact frozen launcher and windowless executable used
        # at logon. No Task Scheduler, real configuration or network access.
        checkout = Path(__file__).resolve().parents[1]
        launcher = checkout / "windows.ps1"
        if not launcher.exists():
            self.skipTest("The launcher stays outside release snapshots")
        home = self.root / "local app data"
        root = home / "Nightwire"
        root.mkdir(parents=True)
        self.config.touch()
        self.config.rename(root / self.config.name)
        self.s.runtime.rename(root / "runtime")
        (root / "actions").write_text("restart\nexit")
        env = dict(os.environ, LOCALAPPDATA=str(home))
        subprocess.run(
            ["powershell.exe", "-NoProfile", "-ExecutionPolicy", "RemoteSigned",
             "-File", str(launcher), "refresh-launcher"],
            cwd=checkout, env=env, check=True, timeout=15,
        )
        bootstrap = root / "runtime/launcher/supervisor.py"
        subprocess.run(
            [Path(sys.executable).with_name("pythonw.exe"), "-E", "-s", "-X", "utf8",
             bootstrap, "--source", checkout],
            cwd=bootstrap.parent, env=env, check=True, timeout=25,
        )
        events = [json.loads(line) for line in (root / "events").read_text().splitlines()]
        self.assertEqual(len(events), 2)
        self.assertEqual(events[1]["notice"]["action"], "restart")

    def test_real_worker_restart_and_queue_delivery(self):
        """Simulate Discord login and Codex only. Use two processes and one database."""
        self.s.startup = 10
        self.s.max_failures = 1
        folder = Path(self.enterContext(tempfile.TemporaryDirectory())).resolve()
        self.config.write_text(
            "guild_id=10000000000000000\nchannel_id=20000000000000000\n"
            "owner_id=30000000000000000\ncodex_steering=false\n"
        )
        worker = self.initial / "nightwire" / "__main__.py"
        worker.write_text(
            f"import sys\nTEST_FOLDER={str(folder)!r}\nsys.path[:0] = {list(sys.path)!r}\ndel sys.modules['nightwire']\n"
            + r"""
import asyncio, os
from pathlib import Path
from unittest.mock import Mock, AsyncMock, patch
import discord
from nightwire.__main__ import serve
from nightwire.discord_bot import NightwireClient

root = Path(os.environ['NIGHTWIRE_SOURCE'])
async def login(client, token):
    cfg = client.config
    channel = Mock(spec=discord.TextChannel, id=cfg.channel_id)
    channel.guild = Mock(id=cfg.guild_id)
    channel.permissions_for.return_value.view_channel = False
    thread = Mock(spec=discord.Thread, id=4, locked=False)
    thread.parent = channel
    client.get_channel = {cfg.channel_id:channel, 4:thread}.get
    manager = client.manager
    first = not manager.thread_ids()
    await client.on_ready()
    if first:
        manager.bind(4, 'codex', Path(TEST_FOLDER),mode='read')
        client.maintenance.request('restart', 4)
        await manager.reply(4, 'pending', AsyncMock())
        await client.maintenance.task
    else:
        await asyncio.gather(*manager.tasks.values())
        assert manager._thread(4)['session'] == 'restored'
        assert any('back online' in call.args[0] for call in thread.send.await_args_list)
        assert not manager.pending_count()
        (root/'success').touch()

async def answer(agent,cwd,prompt,*args,**kwargs):
    with (root/'prompts').open('a') as stream:
        stream.write(prompt+'\n')
    return 'restored', 'finished'

with patch.object(NightwireClient, 'start', login), patch('nightwire.runners.run', answer), patch('nightwire.config.token',return_value='fake'):
    sys.exit(asyncio.run(serve(root/'config.toml')))
"""
        )
        self.assertEqual(self.s.run(), 0)
        self.assertTrue((self.root / "success").exists())
        self.assertEqual((self.root / "prompts").read_text().splitlines(), ["pending"])
