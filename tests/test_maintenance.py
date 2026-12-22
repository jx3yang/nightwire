import asyncio
import json
import os
import sys
import unittest
from datetime import UTC, datetime
from pathlib import Path
from tempfile import TemporaryDirectory
from types import SimpleNamespace
from unittest.mock import AsyncMock, Mock, patch

import discord

from nightwire import runners
from nightwire.config import GENERAL_WRITE, Config, load
from nightwire.discord_bot import create_client
from nightwire.manager import Manager, UserError


class BridgeTests(unittest.IsolatedAsyncioTestCase):
    def setUp(self):
        temp = TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.home = Path(temp.name).resolve()
        self.projects = self.home / "Projects"
        self.source = self.projects / "nightwire"
        self.source.mkdir(parents=True)
        self.control = self.home / "control"
        self.control.mkdir()
        self.state = self.home / "private"
        self.state.mkdir()
        self.env = patch.dict(
            os.environ,
            HOME=str(self.home),
            NIGHTWIRE_CONTROL=str(self.control),
            NIGHTWIRE_SOURCE=str(self.source),
        )
        self.env.start()
        self.addCleanup(self.env.stop)
        self.channel = Mock(spec=discord.TextChannel, id=2)
        self.channel.guild = Mock(id=1)
        self.channel.permissions_for.return_value.view_channel = False
        self.thread = Mock(spec=discord.Thread, id=4, locked=False, mention="<#4>")
        self.thread.parent = self.channel
        self.channel.create_thread.return_value = self.thread
        self.interaction = SimpleNamespace(
            created_at=datetime.now(UTC),
            guild_id=1,
            user=Mock(id=3, bot=False),
            channel=self.channel,
            response=AsyncMock(),
            edit_original_response=AsyncMock(),
        )
        self.cfg = Config(1, 2, 3, {"nightwire": self.source}, frozenset({"nightwire"}))
        self.open()

    def open(self):
        self.manager = Manager(self.cfg, self.state / "sessions.sqlite")
        self.addAsyncCleanup(self.manager.close)
        self.client = create_client(self.cfg, self.manager)
        self.client.get_channel = {2: self.channel, 4: self.thread}.get
        self.client.close = AsyncMock()
        self.admin = self.client.maintenance
        self.admin.booted.set()

    def call(self, name, **kwargs):
        cmd = self.client.tree.get_command(name, guild=self.client.guild_scope)
        return cmd.callback(self.interaction, **kwargs)

    async def test_general_chat_and_followup(self):
        command = self.client.tree.get_command("ask", guild=self.client.guild_scope)
        self.assertEqual([p.name for p in command.parameters if p.required], ["prompt"])
        with patch("nightwire.runners.run", return_value=("session", "answer")) as run:
            await self.call("ask", prompt="random")
            await self.manager.tasks[4]
            self.assertEqual(run.await_args.args[:4], ("codex", self.projects, "random", None))
            self.assertFalse(run.await_args.kwargs["writable"])
            await self.manager.close()
            self.open()
            await self.manager.reply(4, "next", AsyncMock())
            await self.manager.tasks[4]
            self.assertEqual(run.await_args.args[:4], ("codex", self.projects, "next", "session"))
            self.assertFalse(run.await_args.kwargs["writable"])

    async def test_general_writes_require_config_and_explicit_scope(self):
        with self.assertRaisesRegex(UserError, "general_writable"):
            await self.call("ask", prompt="edit", write=True)
        for name in ("ask", "resume", "swarm", "sessions"):
            command = self.client.tree.get_command(name, guild=self.client.guild_scope)
            self.assertNotIn("project", [p.name for p in command.parameters])
        self.channel.create_thread.assert_not_called()
        path = self.state / "config.toml"
        path.write_text(
            "guild_id=10000000000000000\nowner_id=20000000000000000\nchannel_id=30000000000000000\ngeneral_writable=true\n"
        )
        config = load(path)
        self.assertIn(GENERAL_WRITE, config.interactive)
        await self.manager.close()
        self.cfg = Config(1, 2, 3, {}, config.writable, config.interactive)
        self.open()
        with patch("nightwire.interactive.run", return_value=("saved", "done")) as run:
            await self.call("ask", prompt="edit", write=True)
            await self.manager.tasks[4]
            self.assertEqual(run.await_args.args[1], self.projects)
            self.assertTrue(run.await_args.kwargs["writable"])
            self.assertIn("ask", run.await_args.kwargs)
            self.assertIn(
                "writes across repositories", self.channel.create_thread.await_args.kwargs["name"]
            )
        self.manager.begin_drain()
        await self.manager.reply(4, "next", AsyncMock())
        await self.manager.close()
        self.cfg = Config(1, 2, 3, {})
        self.open()
        self.assertIn(4, await self.manager.recover(self.client))
        self.assertFalse(self.manager.tasks)
        with self.assertRaises(UserError):
            self.manager._thread(4)

    async def test_no_git_required_for_general_questions(self):
        with patch("nightwire.runners._spawn", side_effect=OSError) as spawn:
            with self.assertRaises(runners.RunnerError):
                await runners.run("codex", self.projects, "hi", None, AsyncMock())
            args = spawn.await_args.args[0]
            self.assertIn("--skip-git-repo-check", args)
            self.assertIn("read-only", args)

    async def test_ship_from_general_chat_names_the_checkout(self):
        await self.manager.close()
        self.cfg = Config(1, 2, 3, {}, frozenset({GENERAL_WRITE}), frozenset({GENERAL_WRITE}))
        self.open()
        self.manager.bind(4, "codex", GENERAL_WRITE)
        self.interaction.channel = self.thread
        with patch.object(self.manager, "reply") as reply:
            await self.call("ship", prompt="edit")
            self.assertIn(str(self.source), reply.await_args.args[1])
            self.assertTrue(reply.await_args.args[1].endswith("edit"))

    async def test_ship_finishes_before_restart_and_reports_once(self):
        self.interaction.channel = self.thread
        self.manager.bind(4, "codex", "nightwire")
        with patch("nightwire.runners.run", return_value=("sid", "change made")):
            await self.call("ship", prompt="edit")
            await self.manager.tasks[4]
            await self.admin.task
        messages = [call.args[0] for call in self.thread.send.await_args_list]
        self.assertLess(messages.index("<@3> **🔷 Codex**\nchange made"), len(messages) - 1)
        self.assertIn("Local update", messages[-1])
        self.assertEqual(self.admin.exit_code, 75)
        self.client.close.assert_awaited_once()
        request = json.loads((self.control / "request.json").read_text())
        self.assertEqual(request, dict(action="local", guild_id=1, owner_id=3, channel_id=4))
        await self.manager.close()
        self.open()
        self.admin.booted.clear()
        self.admin.trial = True
        self.channel.permissions_for.side_effect = lambda role: Mock(
            view_channel=role is self.channel.guild.me
        )
        (self.control / "accepted").touch()
        (self.control / "notice.json").write_text(json.dumps(dict(request, outcome="success")))
        await self.admin.ready()
        await self.admin.ready()
        self.assertEqual(self.manager._thread(4)["session"], "sid")
        self.assertEqual(self.thread.send.await_count, len(messages) + 1)
        self.assertIn("back online", self.thread.send.await_args.args[0])
        self.assertFalse((self.control / "notice.json").exists())

    async def test_failed_turn_does_not_deploy(self):
        self.manager.bind(4, "codex", "nightwire")
        started = asyncio.Event()
        finish = asyncio.Event()

        async def fail(*args, **kwargs):
            started.set()
            await finish.wait()
            raise runners.RunnerError("failed")

        with patch("nightwire.runners.run", side_effect=fail):
            await self.manager.reply(4, "edit", AsyncMock())
            await asyncio.wait_for(started.wait(), 2)
            self.admin.request("local", 2)
            finish.set()
            await self.admin.task
        self.assertFalse(self.manager.draining)
        self.assertFalse((self.control / "request.json").exists())
        self.client.close.assert_not_awaited()

    async def test_restart_owner_and_duplicate(self):
        self.interaction.user.id = 9
        await self.call("restart")
        self.assertFalse(self.admin.task)
        self.interaction.user.id = 3
        with self.assertRaises(UserError):
            await self.call("rollback")
        await self.call("restart")
        with self.assertRaises(UserError):
            self.admin.request("update", 2)
        await self.admin.task
        self.assertTrue(self.admin.committed)

    async def test_trial_fails_before_ready_if_no_permissions(self):
        self.admin.trial = True
        self.admin.booted.clear()
        with self.assertRaises(RuntimeError):
            await self.admin.ready()
        self.assertFalse((self.control / "ready").exists())

    async def test_agent_lifetime_tied_to_worker(self):
        proc, writer = await runners._spawn(
            [sys.executable, "-c", "import time;print('ready',flush=True);time.sleep(60)"],
            self.home,
            {"PATH": os.defpath},
        )
        try:
            self.assertEqual(await asyncio.wait_for(proc.stdout.readline(), 5), b"ready\n")
        finally:
            os.close(writer)
        try:
            self.assertLess(await asyncio.wait_for(proc.wait(), 5), 0)
        finally:
            if proc.returncode is None:
                await runners._stop(proc)
