import asyncio
import json
import unittest
from types import SimpleNamespace
from unittest.mock import AsyncMock, Mock, patch

import discord

from nightwire.controls import Card, Decision
from nightwire.presentation import AttachmentError, TurnCard, chunks, with_attachments
from nightwire.runners import RunnerError, _command, _progress


def file(name="demo.py", data=b"print('hi')"):
    return SimpleNamespace(
        filename=name,
        size=len(data),
        read=AsyncMock(return_value=data),
        is_voice_message=lambda: name.endswith(".ogg"),
    )


class TestInput(unittest.IsolatedAsyncioTestCase):
    async def test_text_data(self):
        result = await with_attachments("review", [file(), file("diff.txt", "🎨".encode())])
        self.assertTrue(result.startswith("review"))
        self.assertEqual(json.loads(result.splitlines()[-1])[1]["content"], "🎨")

    async def test_rejections(self):
        for files in (
            [file("bad.png")],
            [file("../app.py")],
            [file(data=b"")],
            [file("bad\\name")],
            [file()] * 11,
            [file("hello.ogg")],
        ):
            with self.assertRaises(AttachmentError):
                await with_attachments("review", files)
        with self.assertRaises(AttachmentError):
            await with_attachments("", [])

    async def test_five_large_images_survive_queue_and_codex_input(self):
        from contextlib import ExitStack

        from nightwire.media import codex_input
        from nightwire.uploads import Uploads

        data = b"\x89PNG\r\n\x1a\n" + bytes(8 * 1024 * 1024)
        single = await with_attachments("", [file("one.png", data)])
        self.assertEqual(single.data, data)
        batch = await with_attachments("", [file(f"{n}.png", data) for n in range(5)])
        restored = Uploads.unpack(batch.text, batch.pack())
        with ExitStack() as stack:
            text, paths = restored.prepare(stack)
            self.assertEqual(len(codex_input(text, paths)[1:]), 5)
            for path in paths:
                self.assertEqual(path.read_bytes(), data)

    async def test_ten_files_without_extension_allowlist(self):
        names = ["data [2].tex", "Dockerfile", "résumé #1.R", ".gitignore", "a+b.abc"] * 2
        result = await with_attachments("review", [file(name) for name in names])
        self.assertEqual([item["filename"] for item in json.loads(result.splitlines()[-1])], names)
        with self.assertRaisesRegex(AttachmentError, "Attachment 2 of 2"):
            await with_attachments("review", [file(), file("../secret")])

    async def test_voice_opt_in(self):
        audio = file("note.ogg", b"audio")
        with patch("nightwire.presentation._transcribe", return_value="explain") as transcribe:
            result = await with_attachments("", [audio], voice_model="/models/demo")
            transcribe.assert_called_once_with(b"audio", "/models/demo")
            self.assertEqual(result, "explain")


class TestCard(unittest.IsolatedAsyncioTestCase):
    def setUp(self):
        self.thread = Mock(spec=discord.Thread)
        self.thread.send.return_value = Mock(spec=discord.Message)
        self.controls = Mock()
        self.card = TurnCard(
            self.thread, SimpleNamespace(owner_id=123), notify=True, controls=self.controls
        )
        guard = patch("nightwire.discord_bot.valid_thread", return_value=True)
        self.guard = guard.start()
        self.addCleanup(guard.stop)

    async def test_commentary_is_quiet_and_does_not_replace_controls(self):
        await self.card.start("Codex")
        await self.card.commentary("Update @everyone <@123>")
        update = self.thread.send.await_args
        self.assertTrue(update.kwargs["silent"])
        self.assertTrue(update.kwargs["suppress_embeds"])
        self.assertFalse(update.kwargs["allowed_mentions"].everyone)
        self.assertFalse(update.kwargs["allowed_mentions"].users)
        self.controls.stop.assert_not_called()
        await self.card.stop()
        await self.card.commentary("late")
        self.assertEqual(self.thread.send.await_count, 2)

    async def test_attachment_timeouts_fall_back_to_text(self):
        delivered = []

        async def send(content, **kwargs):
            if "file" in kwargs:
                raise TimeoutError
            delivered.append(content)

        self.thread.send.side_effect = send
        self.thread.permissions_for.return_value.attach_files = True
        await self.card("Intro\n$$a+b$$\nCrucial next steps")
        self.assertIn("a+b", "".join(delivered))
        self.assertIn("Crucial next steps", "".join(delivered))
        delivered.clear()
        await self.card("x" * 50001)
        self.assertEqual("".join(delivered), "x" * 50001)

    async def test_single_card(self):
        await self.card.start("Codex")
        await self.card.progress("Inspecting…")
        await self.card.progress("Inspecting more…")
        await self.card.finish("@everyone <@123>")
        self.controls.stop.assert_called_once()
        edits = self.thread.send.return_value.edit.await_args_list
        self.assertEqual(len(edits), 2)
        self.assertIsNone(edits[-1].kwargs["view"])
        initial, reply = self.thread.send.await_args_list
        self.assertEqual(initial.kwargs["view"], self.controls)
        self.assertTrue(reply.args[0].startswith("<@123> "))
        self.assertEqual([u.id for u in reply.kwargs["allowed_mentions"].users], [123])
        self.assertFalse(reply.kwargs["allowed_mentions"].roles)
        self.assertFalse(reply.kwargs["allowed_mentions"].everyone)

    async def test_stop_and_guard(self):
        from nightwire.manager import UserError

        await self.card.start("Codex")
        await self.card.stop()
        self.thread.send.assert_awaited_once()
        self.guard.return_value = False
        with self.assertRaises(UserError):
            await self.card("answer")
        self.thread.send.assert_awaited_once()

    async def test_table_delivery(self):
        await self.card("| Item | Status |\n|---|---|\n| Catalog | ✅ Ready |")
        body = self.thread.send.await_args.args[0]
        self.assertIn("**Catalog**", body)
        self.assertNotIn("|---", body)

    async def test_attachment_threshold_counts_characters(self):
        source = "🎨" * 50_000
        self.thread.permissions_for.return_value.attach_files = True
        await self.card(source)
        messages = self.thread.send.await_args_list
        self.assertGreater(len(messages), 1)
        self.assertEqual("".join(call.args[0] for call in messages), source)
        for call in messages:
            self.assertNotIn("file", call.kwargs)
            self.assertLessEqual(len(call.args[0].encode("utf-16-le")), 4000)

    async def test_status_edit_timeout_does_not_lose_final_answer(self):
        await self.card.start("Codex")
        self.card.message.edit.side_effect = TimeoutError()
        await self.card.progress("Building")
        await self.card.finish("answer")
        self.assertEqual(self.thread.send.await_args.args[0], "<@123> answer")

    async def test_controls_last_until_task_exit(self):
        card = Card(self.thread, SimpleNamespace(owner_id=123), Mock())
        started = asyncio.Event()

        async def work():
            await card.start("long turn")
            started.set()
            await asyncio.Future()

        task = asyncio.create_task(work())
        try:
            await asyncio.wait_for(started.wait(), 2)
            self.assertIsNone(card.controls.timeout)
            self.assertFalse(card.controls.is_finished())
        finally:
            task.cancel()
            await asyncio.gather(task, return_exceptions=True)
        self.assertTrue(card.controls.is_finished())

    async def test_decision_maps_long_labels_and_retires(self):
        card = Card(self.thread, SimpleNamespace(owner_id=123), Mock())
        choices = ["🌙" * 60] + [str(n) for n in range(1, 25)]

        async def choose(view):
            self.assertIsNone(view.timeout)
            self.assertEqual(len(view.children), 25)
            self.assertEqual(view.children[0].label, "1")
            await view.children[0].callback(AsyncMock())

        with patch.object(Decision, "wait", choose):
            self.assertEqual(await card.ask("Pick", choices), choices[0])
        self.assertTrue(self.thread.send.await_args.kwargs["view"].is_finished())

    async def test_long_answer(self):
        source = "@everyone " * 5000 + "!"
        self.thread.permissions_for.return_value.attach_files = True

        async def inspect(preview, *, file, allowed_mentions, **options):
            self.assertEqual(file.fp.read().decode(), source)
            self.assertLess(len(preview), 2000)
            self.assertFalse(allowed_mentions.everyone)

        self.thread.send.side_effect = inspect
        await self.card(source)
        self.thread.send.assert_awaited_once()
        self.thread.permissions_for.return_value.attach_files = False
        self.thread.send.side_effect = None
        await self.card(source)
        self.assertGreater(self.thread.send.await_count, 2)

    async def test_default_completion_mentions_only_on_first_chunk(self):
        card = TurnCard(self.thread, SimpleNamespace(owner_id=123))
        await card.start("working")
        await card.finish("🎨" * 2400 + " @everyone <@456>")
        initial, first, *rest = self.thread.send.await_args_list
        self.assertFalse(initial.kwargs["allowed_mentions"].users)
        self.assertTrue(first.args[0].startswith("<@123> "))
        self.assertEqual([u.id for u in first.kwargs["allowed_mentions"].users], [123])
        self.assertTrue(rest)
        for part in rest:
            self.assertFalse(part.kwargs["allowed_mentions"].users)
            self.assertFalse(part.kwargs["allowed_mentions"].everyone)
        for part in [first, *rest]:
            self.assertLessEqual(len(part.args[0].encode("utf-16-le")), 4000)

    async def test_completion_on_attachment_and_explicit_mute(self):
        self.thread.permissions_for.return_value.attach_files = True
        await self.card.start("working")
        await self.card.finish("X" * 50001)
        _, preview = self.thread.send.await_args_list
        self.assertTrue(preview.args[0].startswith("<@123> "))
        self.assertEqual(preview.kwargs["allowed_mentions"].users[0].id, 123)
        self.assertIn("file", preview.kwargs)
        muted = TurnCard(self.thread, SimpleNamespace(owner_id=123), notify=False)
        await muted.start("working")
        await muted.finish("answer")
        self.assertEqual(self.thread.send.await_args.args[0], "answer")
        self.assertFalse(self.thread.send.await_args.kwargs["allowed_mentions"].users)

    async def test_no_failure_ping_default(self):
        card = TurnCard(self.thread, SimpleNamespace(owner_id=123))
        await card.start("start")
        await card.fail("failed")
        self.assertEqual(self.thread.send.await_count, 2)
        self.assertFalse(self.thread.send.await_args.kwargs["allowed_mentions"].users)


class TestOutput(unittest.TestCase):
    def test_keep_link_and_words_intact_at_message_boundary(self):
        link = "[Download report](https://example.com/report_(final).pdf)"
        for source in ("a " * 990 + link, "word " * 490):
            parts = list(chunks(source))
            self.assertEqual("".join(parts), source.strip())
            self.assertTrue(parts[0].endswith(" "))
        self.assertEqual(list(chunks("a " * 990 + link))[-1], link)

    def test_fences(self):
        parts = list(chunks("```py\n" + "🎨" * 3300 + "\n```"))
        self.assertEqual(sum(part.count("🎨") for part in parts), 3300)
        for part in parts:
            self.assertLessEqual(len(part.encode("utf-16-le")), 4000)
            self.assertTrue(part.startswith("```py\n") and part.endswith("```"))

    def test_override_and_plan(self):
        for agent in ("codex", "claude"):
            args = _command(agent, None, False, model="model-id", effort="high")
            self.assertIn("model-id", args)
            self.assertIn("high", " ".join(args))
            with self.assertRaises(RunnerError):
                _command(agent, None, False, model="--flag")
            with self.assertRaises(RunnerError):
                _command(agent, None, False, effort="unsafe")
        label = _progress(
            {
                "type": "item.completed",
                "item": {
                    "type": "todo_list",
                    "items": [{"completed": True, "text": "private"}, {}],
                },
            }
        )
        self.assertIn("1 of 2", label)
        self.assertNotIn("private", label)
