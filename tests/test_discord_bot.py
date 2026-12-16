import unittest
from datetime import UTC, datetime
from types import SimpleNamespace
from unittest.mock import AsyncMock, Mock, patch

import discord

from nightwire.discord_bot import chunks, create_client
from nightwire.manager import Manager, UserError


class DiscordTests(unittest.IsolatedAsyncioTestCase):
    def setUp(self):
        config = SimpleNamespace(guild_id=1, channel_id=2, owner_id=3, projects={"demo": "."})
        self.manager = Mock(spec=Manager)
        self.manager.prefs.return_value = {"notify": False}
        self.client = create_client(config, self.manager)
        self.channel = Mock(spec=discord.TextChannel, id=2)
        self.channel.guild = Mock(id=1)
        self.channel.permissions_for.return_value.view_channel = False
        self.thread = Mock(spec=discord.Thread, id=4, mention="<#4>")
        self.thread.parent = self.channel
        self.channel.create_thread.return_value = self.thread
        self.owner = Mock(id=3, bot=False)
        self.interaction = SimpleNamespace(
            created_at=datetime.now(UTC),
            channel=self.channel,
            guild_id=1,
            user=self.owner,
            response=AsyncMock(),
            edit_original_response=AsyncMock(),
        )
        self.message = SimpleNamespace(
            channel=self.thread,
            author=self.owner,
            webhook_id=None,
            content="next",
            attachments=[],
            type=discord.MessageType.reply,
        )

    def command(self, name):
        return self.client.tree.get_command(name, guild=discord.Object(id=1)).callback

    async def test_ask_then_reply(self):
        await self.command("ask")(self.interaction, "first", "codex", "demo")
        self.thread.add_user.assert_awaited_once_with(self.owner)
        self.assertEqual(self.manager.start.await_args.args[:4], (4, "codex", "demo", "first"))
        await self.client.on_message(self.message)
        args = self.manager.reply.await_args.args
        self.assertEqual(args[:2], (4, "next"))
        await args[2]("@everyone")
        options = self.thread.send.await_args.kwargs
        self.assertFalse(options["allowed_mentions"].everyone)
        self.assertTrue(options["suppress_embeds"])

    async def test_reject_untrusted(self):
        for obj, key, bad in [
            (self.owner, "id", 5),
            (self.owner, "bot", True),
            (self.channel, "id", 7),
            (self.channel.guild, "id", 8),
            (self.channel.permissions_for.return_value, "view_channel", True),
        ]:
            original = getattr(obj, key)
            setattr(obj, key, bad)
            await self.command("ask")(self.interaction, "hi", "claude", "demo")
            await self.client.on_message(self.message)
            setattr(obj, key, original)
        self.message.webhook_id = 10
        await self.client.on_message(self.message)
        self.manager.reply.assert_not_called()
        self.channel.create_thread.assert_not_called()

    async def test_control(self):
        self.interaction.channel = self.thread
        self.manager.status.return_value = "running"
        with patch("nightwire.usage.context", return_value="context summary"):
            await self.command("status")(self.interaction)
        self.interaction.edit_original_response.assert_awaited_with(
            content="running\ncontext summary"
        )
        self.manager.reset.side_effect = UserError("busy")
        await self.command("reset")(self.interaction)
        self.interaction.edit_original_response.assert_awaited_with(content="busy")
        await self.command("stop")(self.interaction)
        self.manager.stop.assert_awaited_once_with(4)

    def test_unicode_length(self):
        source = "a" + "🎉" * 3000
        parts = list(chunks(source))
        self.assertTrue(all(len(s.encode("utf-16-le")) <= 4000 for s in parts))
        self.assertEqual("".join(parts), source)
