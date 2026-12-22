"""Use real worker processes, synthetic releases and a temporary control directory."""

import fcntl
import json
import os
import subprocess
import sys
import tempfile
import time
import unittest
from pathlib import Path

from supervisor import Supervisor, request_from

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
if next_action == 'exit':
    raise SystemExit(0)
if next_action == 'die':
    raise SystemExit(1)
request = dict(action=next_action,channel_id=12,guild_id=14,owner_id=16)
(control / 'request.json').write_text(json.dumps(request))
raise SystemExit(75)
"""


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
        with self.assertRaises(ProcessLookupError):
            os.kill(rows[1]["pid"], 0)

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
            fcntl.flock(fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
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
            self.assertEqual(proc.wait(timeout=4), 0)
            log = (self.config.parent / "logs/supervisor.log").read_text()
            self.assertIn("Starting release", log)
            self.assertIn("Supervisor stopped by signal", log)
            with self.assertRaises(ProcessLookupError):
                os.kill(pid, 0)
        finally:
            if proc.poll() is None:
                proc.kill()
                proc.wait()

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
