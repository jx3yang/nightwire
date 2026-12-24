import asyncio
import unittest
from pathlib import Path
from tempfile import TemporaryDirectory
from unittest.mock import AsyncMock, Mock, patch

import discord

from nightwire.config import Config
from nightwire.manager import Manager, UserError
from nightwire.media import Screenshot
from nightwire.runners import RunnerError


class QueueTests(unittest.IsolatedAsyncioTestCase):
    def setUp(self):
        self.state_folder = Path(self.enterContext(TemporaryDirectory())).resolve()
        temp = TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        self.config = Config(1, 2, 3, codex_steering=False)
        self.open()
        self.m.bind(4, "codex", self.root, mode="read")
        self.send = AsyncMock()
        self.thread = Mock(spec=discord.Thread, id=4, locked=False)
        self.thread.parent = Mock(spec=discord.TextChannel, id=2)
        self.thread.parent.guild = Mock(id=1)
        self.thread.parent.permissions_for.return_value.view_channel = False
        self.client = Mock()
        self.client.get_channel.return_value = self.thread
        self.client.card.return_value = self.send
        mock = patch("nightwire.manager.runners.run", return_value=("saved", "answer"))
        self.run = mock.start()
        self.addCleanup(mock.stop)
        self.started = asyncio.Event()
        self.finish = asyncio.Event()

    def open(self):
        self.m = Manager(self.config, self.state_folder / "sessions.sqlite")
        self.addAsyncCleanup(self.m.close)

    async def restart(self):
        await self.m.close()
        self.open()

    async def active(self):
        async def run(*args, **kwargs):
            self.started.set()
            await self.finish.wait()
            return "saved", "answer"

        self.run.side_effect = run
        await self.m.reply(4, "side effect", self.send)
        await asyncio.wait_for(self.started.wait(), 1)

    async def test_drain_and_restore_once(self):
        await self.active()
        await self.m.reply(4, "next", self.send)
        drain = asyncio.create_task(self.m.quiesce())
        await asyncio.sleep(0)
        self.assertFalse(drain.done())
        await self.m.reply(4, "final", self.send)
        self.finish.set()
        self.assertFalse(await drain)
        self.assertEqual(self.m.pending_count(), 2)
        self.run.assert_awaited_once()
        await self.restart()
        self.assertFalse(await self.m.recover(self.client))
        self.assertFalse(await self.m.recover(self.client))
        await self.m.tasks[4]
        self.assertEqual(
            [c.args[2:4] for c in self.run.await_args_list],
            [("side effect", None), ("next", "saved"), ("final", "saved")],
        )
        self.assertEqual(self.m.pending_count(), 0)
        self.assertNotIn(b"side effect", (self.state_folder / "sessions.sqlite").read_bytes())

    async def test_force_escalation_holds_followups(self):
        await self.active()
        await self.m.reply(4, "dependent", self.send)
        drain = asyncio.create_task(self.m.quiesce())
        await asyncio.sleep(0)
        self.assertEqual(await self.m.quiesce(force=True), {4})
        self.assertEqual(await drain, {4})
        await self.restart()
        self.assertIn(4, await self.m.recover(self.client))
        self.assertFalse(self.m.tasks)
        self.assertEqual(self.m.pending(4), ["dependent"])
        with self.assertRaises(UserError):
            await self.m.reply(4, "extra", self.send)
        self.finish.set()
        self.m.resume_queue(4)
        await self.m.tasks[4]
        self.assertEqual(
            [c.args[2] for c in self.run.await_args_list], ["side effect", "dependent"]
        )

    async def test_scope_change_held(self):
        await self.m.quiesce()
        await self.m.reply(4, "pending", self.send)
        for config in (Config(1, 9, 3), Config(9, 2, 3)):
            self.config = config
            await self.restart()
            self.assertIn(4, await self.m.recover(self.client))
            self.assertFalse(self.m.tasks)
        self.config = Config(1, 2, 99, codex_steering=False)
        await self.restart()
        self.assertFalse(await self.m.recover(self.client))
        self.assertEqual(self.m.pending_count(), 0)
        self.run.assert_not_awaited()

    async def test_thread_inaccessible_then_recovered(self):
        await self.m.quiesce()
        await self.m.reply(4, "pending", self.send)
        self.thread.locked = True
        self.assertIn(4, await self.m.recover(self.client))
        self.run.assert_not_awaited()
        self.thread.locked = False
        self.assertFalse(await self.m.recover(self.client))
        await self.m.tasks[4]
        self.run.assert_awaited_once()

    async def test_persist_drop_screenshot_and_cleanup(self):
        await self.m.quiesce()
        await self.m.reply(4, "drop me", self.send)
        picture = Screenshot("inspect", b"test image", "png")
        await self.m.reply(4, picture, self.send)
        self.m.drop(4, 0)
        await self.restart()
        self.assertEqual(self.m.pending(4), [picture])
        await self.m.recover(self.client)
        await self.m.tasks[4]
        self.assertFalse(self.run.await_args.kwargs["image_path"].exists())
        self.assertNotIn(b"test image", (self.state_folder / "sessions.sqlite").read_bytes())

    async def test_stop_after_workspace_moves_still_cancels_and_clears_queue(self):
        await self.active()
        task = self.m.tasks[4]
        await self.m.reply(4, "queued", self.send)
        self.m.db.execute("UPDATE threads SET cwd='missing' WHERE id='4'")
        with self.assertRaises(UserError):
            await self.m.stop(5)
        self.assertFalse(task.done())
        await self.m.stop(4)
        self.assertTrue(task.cancelled())
        self.assertEqual(self.m.pending_count(4), 0)
        self.assertIn(4, self.m.thread_ids())
        with self.assertRaisesRegex(UserError, "working directory"):
            await self.m.reply(4, "new work", self.send)

    async def test_drop_stop_terminate_and_schedule(self):
        self.m.schedule(4, "scheduled", 0, 0, 1)
        job = next(self.m.due(1))
        await self.m.quiesce()
        self.assertFalse(self.m.claim(job, 1))
        await self.m.reply(4, "pending", self.send)
        await self.m.stop(4)
        self.assertFalse(self.m.pending_count())
        await self.m.reply(4, "pending", self.send)
        await self.m.terminate(4)
        self.assertFalse(self.m.db.execute("SELECT * FROM backlog").fetchall())
        self.assertFalse(self.m.queues)

    async def test_failure_during_drain(self):
        await self.active()
        self.run.side_effect = RunnerError("failed")
        self.finish.set()
        self.send.side_effect = RunnerError("delivery failed")
        self.assertEqual(await self.m.quiesce(), {4})

    async def test_shutdown_before_worker(self):
        await self.m.reply(4, "pending", self.send)
        await self.restart()
        self.assertFalse(await self.m.recover(self.client))
        await self.m.tasks[4]
        self.run.assert_awaited_once()

    async def test_failure_between_request_and_handoff(self):
        await self.active()
        self.m.begin_drain()
        task = self.m.tasks[4]
        self.send.side_effect = RunnerError("delivery failed")
        self.finish.set()
        await task
        self.assertFalse(self.m.tasks)
        self.assertEqual(await self.m.quiesce(), {4})
        await self.m.recover(self.client)
        self.assertFalse(await self.m.quiesce())

    async def test_idle_blocks_mutation_until_stop_during_pause(self):
        await self.active()
        self.m.begin_drain()
        await self.m.reply(4, "queued", self.send)
        self.finish.set()
        self.assertFalse(await self.m.quiesce())
        with self.assertRaises(UserError):
            self.m.idle(4)
        with self.assertRaises(UserError):
            await self.m.reset(4)
        await self.m.stop(4)
        self.assertEqual(self.m.idle(4)["session"], "saved")
        await self.restart()
        self.assertFalse(await self.m.recover(self.client))
        self.assertFalse(self.m.tasks)

    async def test_queue_command_preview_and_drop_while_parked(self):
        from types import SimpleNamespace

        from nightwire.discord_bot import create_client

        client = create_client(self.config, self.m)
        self.addAsyncCleanup(client.close)
        command = client.tree.get_command("queue", guild=client.guild_scope).callback
        i = SimpleNamespace(
            guild_id=1,
            user=SimpleNamespace(id=3, bot=False),
            channel=self.thread,
            response=AsyncMock(),
            edit_original_response=AsyncMock(),
        )
        self.m.begin_drain()
        await self.m.reply(4, "first prompt", self.send)
        await self.m.reply(4, Screenshot("screen review", b"private", "png"), self.send)
        await command(i)
        self.assertEqual(
            i.edit_original_response.await_args.kwargs["content"],
            "1. first prompt\n2. screen review",
        )
        await command(i, drop=2)
        self.assertEqual(self.m.pending(4), ["first prompt"])

        for n in range(2, 15):
            await self.m.reply(4, f"item {n} " + "🌙" * 500, self.send)
        await command(i, page=2)
        preview = i.edit_original_response.await_args.kwargs["content"]
        self.assertIn("14 queued", preview)
        self.assertIn("Page 2/3", preview)
        self.assertIn("7. item 7 ", preview)
        self.assertNotIn("13. item 13 ", preview)
        self.assertLessEqual(len(preview.encode("utf-16-le")), 4000)
        await command(i, drop=9, page=2)
        self.assertEqual(self.m.pending_count(4), 13)
        self.assertIn("9. item 10 ", i.edit_original_response.await_args.kwargs["content"])

    async def test_active_queue_keeps_more_than_five_in_order(self):
        await self.active()
        for n in range(12):
            await self.m.reply(4, str(n), self.send)
        self.finish.set()
        await self.m.tasks[4]
        self.assertEqual(
            [call.args[2] for call in self.run.await_args_list][1:], list(map(str, range(12)))
        )
