import asyncio
import os
import sys
import unittest
from pathlib import Path
from tempfile import TemporaryDirectory
from types import SimpleNamespace
from unittest.mock import AsyncMock, Mock, patch

import discord

from nightwire.config import Config
from nightwire.discord_bot import create_client
from nightwire.manager import Manager, UserError
from tests.cli import fake_cli


class TerminationTests(unittest.IsolatedAsyncioTestCase):
    def setUp(self):
        self.state_folder = Path(self.enterContext(TemporaryDirectory())).resolve()
        tmp = TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.config = Config(1, 2, 3, codex_steering=False)
        self.m = Manager(self.config, self.state_folder / "sessions.sqlite")
        self.client = create_client(self.config, self.m)
        self.addAsyncCleanup(self.client.close)
        self.parent = Mock(spec=discord.TextChannel, id=2)
        self.parent.guild = Mock(id=1)
        self.parent.permissions_for.return_value.view_channel = False
        self.thread = Mock(spec=discord.Thread, id=4)
        self.thread.parent = self.parent
        self.m.bind(
            4, "codex", self.root, session="0199a213-81c0-7800-8aa1-bbab2a035a53", mode="read"
        )
        self.m.schedule(4, "check", 10, 0, 1)
        self.event = SimpleNamespace(guild_id=1, parent_id=2, thread_id=4)

    async def test_deletion_stops_running_cli_and_discards_queue(self):
        fake_cli(self)
        cli = self.root / "codex"
        cli.write_text(f"""#!{sys.executable}
import os, time
with open("pid", "w") as out:
    out.write(str(os.getpid()))
print('{{"type":"item.started","item":{{"type":"command_execution"}}}}', flush=True)
time.sleep(60)
""")
        cli.chmod(0o700)
        ready = asyncio.Event()

        async def send(text):
            if "command" in text:
                ready.set()

        with patch.dict(os.environ, PATH=str(self.root)):
            await self.m.reply(4, "start", send)
            await asyncio.wait_for(ready.wait(), 3)
            pid = int((self.root / "pid").read_text())
            await self.m.reply(4, "queued", send)
            self.m.db.execute("UPDATE threads SET cwd='missing'")
            await asyncio.wait_for(self.client.on_raw_thread_delete(self.event), 3)
        if os.name == "nt":
            import win32process

            self.assertNotIn(pid, win32process.EnumProcesses())
        else:
            with self.assertRaises(ProcessLookupError):
                os.kill(pid, 0)
        self.assertFalse(self.m.tasks)
        self.assertFalse(self.m.queues)
        self.assertFalse(self.m.thread_ids())
        self.assertFalse(self.m.db.execute("SELECT * FROM schedules").fetchall())

    async def test_terminate_both_agents_and_idempotent(self):
        self.m.db.execute("UPDATE prefs SET strategy='compare'")
        self.m.db.execute("INSERT INTO peers VALUES ('4','peer')")
        ready = asyncio.Event()
        started = set()
        cancelled = set()

        async def wait(agent, *args, **kwargs):
            started.add(agent)
            if len(started) == 2:
                ready.set()
            try:
                await asyncio.Future()
            finally:
                cancelled.add(agent)

        with patch("nightwire.runners.run", side_effect=wait):
            await self.m.reply(4, "work", AsyncMock())
            await asyncio.wait_for(ready.wait(), 1)
            await self.client.on_raw_thread_delete(self.event)
            await self.client.on_raw_thread_delete(self.event)
        self.assertEqual(cancelled, {"claude", "codex"})
        self.assertFalse(self.m.bound("peer"))
        self.assertFalse(self.m.board())
        with self.assertRaises(UserError):
            await self.m.reply(4, "next", AsyncMock())

    async def test_wrong_parent_or_guild(self):
        for guild, parent in ((9, 2), (1, 9)):
            await self.client.on_raw_thread_delete(
                SimpleNamespace(guild_id=guild, parent_id=parent, thread_id=4)
            )
        self.assertEqual(self.m.thread_ids(), [4])

    async def test_offline_reconciliation_preserves_archives_and_forbidden(self):
        self.client.get_channel = Mock(side_effect={2: self.parent}.get)
        self.thread.archived = True
        self.client.fetch_channel = AsyncMock(return_value=self.thread)
        await self.client.reconcile_threads()
        self.assertEqual(self.m.thread_ids(), [4])
        for error, code in [
            (discord.Forbidden, 50001),
            (discord.NotFound, 10008),
            (discord.NotFound, 10003),
        ]:
            self.client.fetch_channel.side_effect = error(
                Mock(status=403 if code == 50001 else 404), {"code": code, "message": "test"}
            )
            await self.client.reconcile_threads()
            self.assertEqual(self.m.thread_ids(), [] if code == 10003 else [4])

    async def test_close_command(self):
        interaction = SimpleNamespace(
            channel=self.thread,
            guild_id=1,
            user=SimpleNamespace(id=3, bot=False),
            response=AsyncMock(),
            edit_original_response=AsyncMock(),
        )
        cmd = self.client.tree.get_command("close", guild=self.client.guild_scope)
        await cmd.callback(interaction)
        self.thread.edit.assert_awaited_once_with(archived=True)
        self.assertFalse(self.m.thread_ids())
        self.assertFalse(self.m.bound("0199a213-81c0-7800-8aa1-bbab2a035a53"))
