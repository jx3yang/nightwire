import json
import os
import unittest
from datetime import UTC, datetime
from pathlib import Path
from tempfile import TemporaryDirectory
from types import SimpleNamespace
from unittest.mock import AsyncMock, Mock, patch

import discord

from nightwire.discord_bot import chunks, create_client
from nightwire.manager import Manager, UserError
from nightwire.paths import PROJECTS


class DiscordTests(unittest.IsolatedAsyncioTestCase):
    def setUp(self):
        config = SimpleNamespace(guild_id=1, channel_id=2, owner_id=3)
        self.manager = Mock(spec=Manager, db=Mock())
        self.manager.pending_delivery.return_value = None
        self.manager.default_directory.return_value = Path("/test/Projects")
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
        await self.command("ask")(self.interaction, "first", "codex")
        self.thread.add_user.assert_awaited_once_with(self.owner)
        self.assertEqual(
            self.manager.start.await_args.args[:4], (4, "codex", Path("/test/Projects"), "first")
        )
        await self.client.on_message(self.message)
        args = self.manager.reply.await_args.args
        self.assertEqual(args[:2], (4, "next"))
        await args[2]("@everyone")
        options = self.thread.send.await_args.kwargs
        self.assertFalse(options["allowed_mentions"].everyone)
        self.assertTrue(options["suppress_embeds"])

    async def test_custom_name_overrides_topic_and_default_still_works(self):
        await self.command("ask")(self.interaction, "hi", topic="ignored", name="Roblox 🏝️")
        self.assertEqual(self.channel.create_thread.await_args.kwargs["name"], "Roblox 🏝️")
        await self.command("swarm")(self.interaction, "codex", "review", "test", name="QA")
        self.assertEqual(self.channel.create_thread.await_args.kwargs["name"], "QA")
        await self.command("ask")(self.interaction, "hi", topic="Login")
        self.assertEqual(
            self.channel.create_thread.await_args.kwargs["name"],
            f"Codex · {PROJECTS} · Login",
        )

    async def test_invalid_name_before_creation(self):
        for name in ("   ", "x" * 101, "one\ntwo", "🚀" * 51):
            with self.assertRaisesRegex(UserError, "thread name"):
                await self.command("ask")(self.interaction, "hello", name=name)
        self.channel.create_thread.assert_not_awaited()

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
            await self.command("ask")(self.interaction, "hi", "claude")
            await self.client.on_message(self.message)
            setattr(obj, key, original)
        self.message.webhook_id = 10
        await self.client.on_message(self.message)
        self.manager.reply.assert_not_called()
        self.channel.create_thread.assert_not_called()

    async def test_avatar_preview_and_apply(self):
        from nightwire.icons import avatar

        bot = Mock(edit=AsyncMock())
        self.client._connection.user = bot
        command = self.command("avatar")
        previews = []

        async def inspect(**kwargs):
            if "attachments" in kwargs:
                previews.append(kwargs["attachments"][0].fp.read())

        self.interaction.edit_original_response.side_effect = inspect
        for style in ("nightwire", "aurora", "sunset"):
            await command(self.interaction, style=style)
        self.assertEqual(len(set(previews)), 3)
        self.assertTrue(all(image.startswith(b"\x89PNG\r\n\x1a\n") for image in previews))
        bot.edit.assert_not_awaited()
        await command(self.interaction, style="aurora", apply=True)
        bot.edit.assert_awaited_once_with(avatar=avatar("aurora"))

    async def test_avatar_rejects_untrusted_or_invalid_uploads(self):
        bot = Mock(edit=AsyncMock())
        self.client._connection.user = bot
        command = self.command("avatar")
        file = SimpleNamespace(
            filename="avatar.png", size=100, read=AsyncMock(return_value=b"invalid")
        )
        self.owner.id = 9
        await command(self.interaction, image=file, apply=True)
        file.read.assert_not_awaited()
        self.owner.id = 3
        with self.assertRaises(UserError):
            await command(self.interaction, image=file, apply=True)
        file.size = 5 * 1024 * 1024
        with self.assertRaises(UserError):
            await command(self.interaction, image=file, apply=True)
        bot.edit.assert_not_awaited()

    async def test_agent_labels_preserve_stop_and_mentions(self):
        from nightwire.controls import Card

        for agent, badge in (("codex", "🔷 Codex"), ("claude", "🔶 Claude")):
            card = Card(self.thread, self.client.config, self.manager)
            card.identity(agent, "solo")
            await card.start(f"**{agent}** · saved session · read-only · Working…")
            call = self.thread.send.await_args
            self.assertIn(badge, call.args[0])
            self.assertEqual(call.kwargs["view"].children[0].label, "Stop and clear queue")
            await card.finish("@everyone")
            reply = self.thread.send.await_args
            self.assertTrue(reply.args[0].startswith(f"<@3> **{badge}**"))
            self.assertFalse(reply.kwargs["allowed_mentions"].everyone)

    def replay_history(self, *messages):
        self.interaction.channel = self.thread
        self.client._connection.user = Mock(id=11)
        self.manager._thread.return_value = {"agent": "codex", "cwd": "/workspace"}
        self.thread.history.return_value = AsyncMock()
        self.thread.history.return_value.__aiter__.return_value = messages

    def previous(self, content, *, author=11, silent=False, attachments=(), webhook=None):
        return SimpleNamespace(
            content=content,
            author=Mock(id=author),
            webhook_id=webhook,
            components=[],
            flags=SimpleNamespace(suppress_notifications=silent),
            attachments=attachments,
        )

    async def test_resend_matches_generated_images_to_the_recorded_answer(self):
        home = Path(self.enterContext(TemporaryDirectory())).resolve()
        self.enterContext(patch.object(Path, "home", return_value=home))
        sid = "0199a213-81c0-7800-8aa1-bbab2a035a53"
        image = home / ".codex/generated_images" / sid / "diagram.png"
        image.parent.mkdir(parents=True)
        image.write_bytes(b"test")
        source = home / ".codex/sessions/2026/01/01" / f"rollout-test-{sid}.jsonl"
        source.parent.mkdir(parents=True)
        event = dict(
            type="item_completed",
            thread_id=sid,
            turn_id="one",
            item=dict(
                type="Extension",
                kind="image_gen.generation",
                status="completed",
                savedPath=str(image),
            ),
        )
        done = dict(type="task_complete", turn_id="one", last_agent_message="Diagram.")
        source.write_text(
            "".join(
                json.dumps(dict(type="event_msg", payload=item)) + "\n"
                for item in (event, event, done)
            )
        )
        self.replay_history(self.previous("**🔷 Codex**\nDiagram."))
        self.manager._thread.return_value["session"] = sid
        self.thread.guild.filesize_limit = 100
        await self.command("resend")(self.interaction)
        files = self.thread.send.await_args.kwargs["files"]
        self.assertEqual([f.filename for f in files], ["diagram.png"])
        self.manager.reply.assert_not_awaited()
        self.thread.send.reset_mock()
        done["last_agent_message"] = "Area $x^2$"
        source.write_text(
            "".join(
                json.dumps(dict(type="event_msg", payload=item)) + "\n" for item in (event, done)
            )
        )
        self.replay_history(self.previous("**🔷 Codex**\nArea x²"))
        self.manager._thread.return_value["session"] = sid
        await self.command("resend")(self.interaction)
        self.assertEqual(self.thread.send.await_args.kwargs["files"][0].filename, "diagram.png")
        self.thread.send.reset_mock()
        self.replay_history(self.previous("**🔷 Codex**\nDifferent."))
        self.manager._thread.return_value["session"] = sid
        await self.command("resend")(self.interaction)
        self.assertNotIn("files", self.thread.send.await_args.kwargs)

    async def test_resend_uses_current_uploads_without_model(self):
        root = Path(self.enterContext(TemporaryDirectory())).resolve()
        (root / "demo.wav").write_bytes(b"audio")
        (root / "clip.mp3").write_bytes(b"clip")
        self.replay_history(
            self.previous("Attach to this thread? · clip.mp3", silent=True),
            self.previous("[second](clip.mp3)"),
            self.previous("**🔷 Codex**\n[first](demo.wav)"),
            self.previous("**🔶 Claude**\nolder reply"),
        )
        self.manager._thread.return_value["cwd"] = str(root)
        self.thread.guild.filesize_limit = 100
        await self.command("resend")(self.interaction)
        text, files = self.thread.send.await_args_list
        self.assertEqual(text.args[0], "**🔷 Codex**\n[first](demo.wav)\n[second](clip.mp3)")
        self.assertEqual([f.filename for f in files.kwargs["files"]], ["demo.wav", "clip.mp3"])
        self.manager.start.assert_not_awaited()
        self.manager.reply.assert_not_awaited()

    @unittest.skipUnless(os.name == "nt", "Windows desktop")
    async def test_resend_markdown_file_controls(self):
        root = Path(self.enterContext(TemporaryDirectory())).resolve()
        doc = root / "PrismStudy" / "README.md"
        doc.parent.mkdir()
        doc.write_bytes(b"# Overview")
        self.replay_history(
            self.previous("PrismStudy\\README.md \u00b7 available for 1 hour", silent=True),
            self.previous("**\U0001f537 Codex**\n[README](PrismStudy/README.md)"),
        )
        self.manager._thread.return_value["cwd"] = str(root)
        self.thread.guild.filesize_limit = 100
        await self.command("resend")(self.interaction)
        text, offer = self.thread.send.await_args_list
        self.assertNotIn("available for", text.args[0])
        self.assertEqual(
            {b.label for b in offer.kwargs["view"].children},
            {"Open original", "Show in Explorer", "Attach file"},
        )
        self.manager.reply.assert_not_awaited()
        self.manager.start.assert_not_awaited()

    async def test_resend_media_in_work_directory(self):
        root = Path(self.enterContext(TemporaryDirectory())).resolve()
        self.enterContext(patch.object(Path, "home", return_value=root))
        self.enterContext(patch("nightwire.paths.projects", return_value=root / "Projects"))
        root = root / "Projects"
        clip = root / "project/.work/design-check.wav"
        clip.parent.mkdir(parents=True)
        clip.write_bytes(b"audio")
        self.replay_history(
            self.previous("**🔷 Codex**\n🎧 [Listen](./project/.work/design-check.wav)")
        )
        self.manager._thread.return_value["cwd"] = str(root)
        self.thread.guild.filesize_limit = 100
        await self.command("resend")(self.interaction)
        files = self.thread.send.await_args.kwargs["files"]
        self.assertEqual([file.filename for file in files], ["design-check.wav"])
        self.manager.reply.assert_not_awaited()

    async def test_resend_skips_nonanswers_and_suppresses_mentions(self):
        self.replay_history(
            self.previous("**🔷 Codex**\nwebhook", webhook=5),
            self.previous("**🔷 Codex**\nprogress", silent=True),
            self.previous("**🔷 Codex**\nowner", author=3),
            self.previous("**🔶 Claude**\n@everyone"),
        )
        await self.command("resend")(self.interaction)
        self.thread.send.assert_awaited_once()
        call = self.thread.send.await_args
        self.assertEqual(call.args[0], "**🔶 Claude**\n@everyone")
        self.assertFalse(call.kwargs["allowed_mentions"].everyone)

    async def test_resend_strips_owner_mention_and_keeps_chunks(self):
        self.replay_history(
            self.previous("more"),
            self.previous("<@3> **🔷 Codex**\nfirst"),
        )
        await self.command("resend")(self.interaction)
        self.thread.send.assert_awaited_once()
        call = self.thread.send.await_args
        self.assertEqual(call.args[0], "**🔷 Codex**\nfirst\nmore")
        self.assertFalse(call.kwargs["allowed_mentions"].users)

    async def test_resend_prioritizes_unconfirmed_result(self):
        self.replay_history(self.previous("**🔷 Codex**\nStale answer"))
        self.manager.pending_delivery.return_value = dict(
            id=17, heading="**🔷 Codex**\n", answer="Completed"
        )
        await self.command("resend")(self.interaction)
        self.thread.history.assert_not_called()
        self.assertEqual(self.thread.send.await_args.args[0], "**🔷 Codex**\nCompleted")
        self.manager.acknowledge_delivery.assert_called_once_with(4, 17)
        self.manager.reply.assert_not_awaited()

    async def test_resend_markdown_attachment(self):
        file = SimpleNamespace(
            filename="nightwire-answer.md", read=AsyncMock(return_value=b"complete answer")
        )
        self.replay_history(
            self.previous(
                "**🔷 Codex**\npreview\n\n**Full response attached** · Markdown", attachments=[file]
            )
        )
        await self.command("resend")(self.interaction)
        self.assertEqual(self.thread.send.await_args.args[0], "**🔷 Codex**\ncomplete answer")

    async def test_resend_owner_thread_only_and_no_answer(self):
        await self.command("resend")(self.interaction)
        self.replay_history(self.previous("**🔷 Codex** · Saved session connected"))
        self.owner.id = 99
        await self.command("resend")(self.interaction)
        self.thread.history.assert_not_called()
        self.manager._thread.assert_not_called()
        self.owner.id = 3
        await self.command("resend")(self.interaction)
        self.thread.send.assert_not_awaited()
        self.assertIn(
            "No previous", self.interaction.edit_original_response.await_args.kwargs["content"]
        )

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

    async def test_expired_ask_stops_before_thread_or_task(self):
        i = self.interaction
        i.response.defer.side_effect = discord.NotFound(Mock(status=404), {"code": 10062})
        with self.assertLogs("nightwire.discord_bot", "WARNING") as logs:
            await self.command("ask")(i, "private prompt")
        self.assertNotIn("private prompt", str(logs.output))
        self.assertEqual(self.client.missed_commands, 1)
        self.channel.create_thread.assert_not_awaited()
        self.manager.start.assert_not_awaited()
        i.response.send_message.assert_not_awaited()

    async def test_command_error_does_not_retry_dead_interactions(self):
        i = self.interaction
        i.response.is_done = Mock(return_value=False)
        for code in (10062, 40060):
            cause = discord.HTTPException(Mock(status=400), {"code": code})
            error = discord.app_commands.CommandInvokeError(Mock(), cause)
            await self.client.tree.on_error(i, error)
        i.response.send_message.assert_not_awaited()
        i.edit_original_response.assert_not_awaited()

    async def test_error_delivery_failure_is_contained(self):
        i = self.interaction
        i.response.is_done = Mock(return_value=False)
        i.response.send_message.side_effect = discord.NotFound(Mock(status=404), {"code": 10062})
        await self.client.tree.on_error(i, discord.NotFound(Mock(status=404), {"code": 10003}))
        i.response.send_message.assert_awaited_once()
        i.response.is_done.return_value = True
        i.edit_original_response.side_effect = TimeoutError()
        await self.client.tree.on_error(i, UserError("Try again"))
        i.edit_original_response.assert_awaited_once_with(content="Try again")

    async def test_gpu_probe_owner_only(self):
        with patch("nightwire.gpu.probe", return_value="CUDA ready") as probe:
            self.owner.id = 7
            await self.command("gpu")(self.interaction)
            probe.assert_not_awaited()
            self.owner.id = 3
            await self.command("gpu")(self.interaction)
            probe.assert_awaited_once()
            self.interaction.edit_original_response.assert_awaited_once_with(content="CUDA ready")

    async def test_help_covers_all_commands_and_fits_private_messages(self):
        from nightwire.help import GUIDES, guide

        registered = {
            cmd.name for cmd in self.client.tree.get_commands(guild=self.client.guild_scope)
        }
        listed = [name for _, names, _, _ in GUIDES.values() for name in names.split()]
        self.assertCountEqual(listed, registered)
        for topic in ["", *GUIDES, "missing", "e"]:
            text = guide(topic)
            self.assertLessEqual(len(text.encode("utf-16-le")), 4000, topic)
        for topic, (_, names, _, _) in GUIDES.items():
            for name in names.split():
                self.assertEqual(guide("/" + name), guide(topic))
                self.assertIn("/" + name, guide(topic))
        self.assertEqual(guide("  EFFORT "), guide("status"))
        self.assertIn("No matching topic", guide("@everyone"))
        self.assertNotIn("@everyone", guide("@everyone"))

    async def test_help_search_in_parent_and_thread(self):
        cmd = self.client.tree.get_command("help", guild=self.client.guild_scope)
        autocomplete = cmd._params["topic"].autocomplete
        i = self.interaction
        for channel in (self.channel, self.thread):
            i.channel = channel
            await cmd.callback(i)
            self.assertIn("/status", i.edit_original_response.await_args.kwargs["content"])
            i.response.defer.assert_awaited_with(ephemeral=True, thinking=True)
            await cmd.callback(i, topic="effort")
            result = i.edit_original_response.await_args.kwargs["content"]
            for text in ("xhigh", "Default", "/usage", "/context"):
                self.assertIn(text, result)
            self.assertEqual([c.value for c in await autocomplete(i, "tokens")], ["status"])
        i.edit_original_response.reset_mock()
        self.owner.id = 8
        self.assertEqual(await autocomplete(i, ""), [])
        await cmd.callback(i, topic="audio")
        i.edit_original_response.assert_not_awaited()
        self.owner.id = 3
        self.channel.permissions_for.return_value.view_channel = True
        self.assertEqual(await autocomplete(i, ""), [])
        await cmd.callback(i)
        i.edit_original_response.assert_not_awaited()
