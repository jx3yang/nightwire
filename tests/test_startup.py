"""Exercise trial login, command sync, gateway recovery and promotion offline."""

import json
import os
import unittest
from pathlib import Path
from tempfile import TemporaryDirectory
from unittest.mock import AsyncMock, Mock, patch

import discord

from nightwire.__main__ import serve
from nightwire.config import Config
from nightwire.discord_bot import NightwireClient
from nightwire.manager import Manager


class StartupTests(unittest.IsolatedAsyncioTestCase):
    def setUp(self):
        self.root = Path(self.enterContext(TemporaryDirectory())).resolve()
        self.control = self.root / "boot"
        self.control.mkdir()
        self.enterContext(
            patch.dict(
                os.environ,
                NIGHTWIRE_CONTROL=str(self.control),
                NIGHTWIRE_TRIAL="1",
                NIGHTWIRE_RELEASE="candidate",
                NIGHTWIRE_PREVIOUS="legacy",
            )
        )
        self.cfg = Config(1, 2, 3, codex_steering=False)
        self.enterContext(patch("nightwire.config.load", return_value=self.cfg))
        self.enterContext(patch("nightwire.config.token", return_value="fake"))
        self.path = self.root / "config.toml"

    def phase(self):
        return json.loads((self.root / "last-trial.json").read_text())["phase"]

    async def test_gateway_timeout_then_successful_trial(self):
        (self.control / "accepted").touch()
        attempts = []
        parent = Mock(spec=discord.TextChannel, id=2)
        parent.guild = Mock(id=1)
        parent.permissions_for.side_effect = lambda role: Mock(view_channel=role is parent.guild.me)

        async def login(client, token):
            attempts.append(client)
            client.get_channel = {2: parent}.get
            client.tree.sync = AsyncMock()
            await client.setup_hook()
            if len(attempts) == 1:
                # Exercise discord.py's first websocket failure before self.ws exists.
                with (
                    patch(
                        "discord.gateway.DiscordWebSocket.from_client", side_effect=TimeoutError()
                    ),
                    patch("discord.client.ExponentialBackoff.delay", return_value=0),
                ):
                    await client.connect()
            else:
                await client.on_ready()
                self.assertTrue(client.maintenance.booted.is_set())

        with patch.object(NightwireClient, "start", login):
            self.assertEqual(await serve(self.path), 0)
        self.assertEqual(len(attempts), 2)
        self.assertTrue(all(c.manager.closed and c.power_task.done() for c in attempts))
        self.assertEqual(self.phase(), "online")

    async def test_failed_command_sync_stops_before_promotion(self):
        async def login(client, token):
            client.tree.sync = AsyncMock(side_effect=discord.LoginFailure("synthetic"))
            await client.setup_hook()

        with patch.object(NightwireClient, "start", login):
            with self.assertRaises(discord.LoginFailure):
                await serve(self.path)
        self.assertFalse((self.control / "ready").exists())
        self.assertEqual(self.phase(), "command sync")
        self.assertNotIn("synthetic", (self.root / "last-trial.json").read_text())

    async def test_retry_budget_and_unrelated_errors(self):
        with (
            patch("nightwire.__main__.asyncio.sleep", new_callable=AsyncMock),
            patch.object(NightwireClient, "start", side_effect=ConnectionResetError()) as login,
        ):
            self.assertEqual(await serve(self.path), 76)
            self.assertEqual(login.await_count, 3)
        with patch.object(NightwireClient, "start", side_effect=AttributeError("other")) as login:
            with self.assertRaises(AttributeError):
                await serve(self.path)
            login.assert_awaited_once()

    async def test_failed_trial_positions_are_replaced_once(self):
        db = self.root / "sessions.sqlite"
        m = Manager(self.cfg, db)
        folder = Path(self.enterContext(TemporaryDirectory())).resolve()
        m.bind(4, "codex", folder, mode="read")
        m.reset_cursor(4, 10)
        await m.close()
        m = Manager(self.cfg, db)
        self.addAsyncCleanup(m.close)
        self.assertEqual(m.cursor(4), 10)
        m.activate_inbox("candidate", "legacy")
        self.assertTrue(m.seen(4, 11))
        m.advance(4, m.boot_cursor + 42)
        position = m.cursor(4)
        m.activate_inbox("candidate", "candidate")
        self.assertEqual(m.cursor(4), position)
        m.activate_inbox("next", "candidate")
        self.assertEqual(m.cursor(4), position)
        m.activate_inbox("next", "legacy")
        self.assertEqual(m.cursor(4), m.boot_cursor)
