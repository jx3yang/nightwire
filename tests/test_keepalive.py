import asyncio
import unittest
from datetime import UTC, datetime
from pathlib import Path
from tempfile import TemporaryDirectory
from types import SimpleNamespace
from unittest.mock import AsyncMock, Mock

import discord

from nightwire.clockwork import KEEPALIVE_INTERVAL, tick
from nightwire.config import Config
from nightwire.discord_bot import create_client
from nightwire.manager import Manager

NOW = 1800000000


def snowflake(stamp):
    return discord.utils.time_snowflake(datetime.fromtimestamp(stamp, UTC))


class KeepaliveTests(unittest.IsolatedAsyncioTestCase):
    def setUp(self):
        self.state_folder = Path(self.enterContext(TemporaryDirectory())).resolve()
        self.home = Path(self.enterContext(TemporaryDirectory()))
        self.cfg = Config(1, 2, 3, codex_steering=False)
        self.parent = Mock(spec=discord.TextChannel, id=2)
        self.parent.guild = Mock(id=1)
        self.parent.permissions_for.return_value.view_channel = False
        self.thread = Mock(spec=discord.Thread, id=4, locked=False, archived=True)
        self.thread.parent = self.parent
        self.thread.last_message_id = snowflake(NOW - KEEPALIVE_INTERVAL)
        self.open()
        self.m.bind(4, "codex", self.home, mode="read")

    def open(self):
        self.m = Manager(self.cfg, self.state_folder / "db")
        self.client = create_client(self.cfg, self.m)
        self.client.get_channel = {2: self.parent, 4: self.thread}.get
        self.addAsyncCleanup(self.client.close)

    async def test_inactive_only_silent_no_agent_and_no_catchup_burst(self):
        await tick(self.client, NOW - 1)
        self.thread.send.assert_not_awaited()
        await asyncio.gather(tick(self.client, NOW), tick(self.client, NOW))
        self.thread.send.assert_awaited_once()
        call = self.thread.send.await_args
        self.assertTrue(call.kwargs["silent"])
        self.assertFalse(call.kwargs["allowed_mentions"].users)
        self.assertIn("/keepalive", call.args[0])
        self.assertFalse(self.m.tasks)
        self.assertFalse(self.m.pending_count())
        await self.client.close()
        self.open()
        await tick(self.client, NOW + 100)
        self.thread.send.assert_awaited_once()
        await tick(self.client, NOW + 5 * 86400)
        self.assertEqual(self.thread.send.await_count, 2)

    async def test_regular_message_resets_timer(self):
        self.thread.last_message_id = snowflake(NOW - 20)
        await tick(self.client, NOW)
        await tick(self.client, NOW + KEEPALIVE_INTERVAL - 21)
        self.thread.send.assert_not_awaited()
        await tick(self.client, NOW + KEEPALIVE_INTERVAL - 20)
        self.thread.send.assert_awaited_once()

    async def test_owner_toggle_persists_and_is_scoped(self):
        cmd = self.client.tree.get_command("keepalive", guild=self.client.guild_scope).callback
        i = SimpleNamespace(
            user=Mock(id=99, bot=False),
            guild_id=1,
            channel=self.thread,
            response=AsyncMock(),
            edit_original_response=AsyncMock(),
        )
        await cmd(i, False)
        self.assertTrue(self.m.keepalive(4))
        i.user.id = 3
        await cmd(i, False)
        self.assertIn("off", i.edit_original_response.await_args.kwargs["content"])
        await self.client.close()
        self.open()
        self.m.bind(5, "codex", self.home, mode="read")
        self.assertTrue(self.m.keepalive(5))
        await self.m.terminate(5)
        await tick(self.client, NOW)
        self.thread.send.assert_not_awaited()
        self.m.keepalive(4, True)
        await tick(self.client, NOW)
        self.thread.send.assert_awaited_once()
        await self.m.terminate(4)
        self.assertFalse(self.m.db.execute("SELECT 1 FROM thread_keepalive").fetchone())

    async def test_permissions_locks_and_shutdown(self):
        self.parent.permissions_for.return_value.view_channel = True
        await tick(self.client, NOW)
        self.parent.permissions_for.return_value.view_channel = False
        self.thread.locked = True
        await tick(self.client, NOW)
        self.thread.locked = False
        self.m.begin_drain()
        await tick(self.client, NOW + 86400)
        self.thread.send.assert_not_awaited()

    async def test_uncached_thread_rechecks_toggle_after_fetch(self):
        self.client.get_channel = {2: self.parent}.get

        async def fetch(tid):
            self.m.keepalive(tid, False)
            return self.thread

        self.client.fetch_channel = AsyncMock(side_effect=fetch)
        await tick(self.client, NOW)
        self.client.fetch_channel.assert_awaited_once_with(4)
        self.thread.send.assert_not_awaited()

    async def test_unavailable_thread_retries_after_delay(self):
        self.thread.send.side_effect = [TimeoutError(), None]
        await tick(self.client, NOW)
        await tick(self.client, NOW + 30)
        self.thread.send.assert_awaited_once()
        await tick(self.client, NOW + 600)
        self.assertEqual(self.thread.send.await_count, 2)
