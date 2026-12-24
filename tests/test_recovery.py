import asyncio
import json
import sqlite3
import unittest
from pathlib import Path
from tempfile import TemporaryDirectory
from types import SimpleNamespace
from unittest.mock import AsyncMock, Mock, patch

import discord

from nightwire.config import Config
from nightwire.discord_bot import create_client
from nightwire.manager import Manager


class RecoveryTests(unittest.IsolatedAsyncioTestCase):
    def setUp(self):
        self.state_folder = Path(self.enterContext(TemporaryDirectory())).resolve()
        self.root = Path(self.enterContext(TemporaryDirectory())).resolve()
        self.cfg = Config(1, 2, 3, codex_steering=False)
        self.parent = Mock(spec=discord.TextChannel, id=2)
        self.parent.guild = Mock(id=1)
        self.parent.permissions_for.return_value.view_channel = False
        self.thread = Mock(spec=discord.Thread, id=4, locked=False)
        self.thread.parent = self.parent
        self.messages = []
        self.error = False
        self.thread.history = self.history
        self.send = AsyncMock()
        self.run = self.enterContext(patch("nightwire.runners.run", return_value=("sid", "done")))
        self.open()
        self.m.bind(4, "codex", self.root, mode="read")
        self.base = self.m.cursor(4)

    def open(self):
        self.m = Manager(self.cfg, self.state_folder / "sessions.sqlite")
        self.client = create_client(self.cfg, self.m)
        self.addAsyncCleanup(self.client.close)
        self.client.get_channel = {2: self.parent, 4: self.thread}.get
        self.client.card = lambda thread: self.send
        self.client.maintenance.booted.set()

    def message(self, number, **fields):
        msg = SimpleNamespace(
            id=self.base + number,
            channel=self.thread,
            author=SimpleNamespace(id=3, bot=False),
            type=discord.MessageType.default,
            webhook_id=None,
            content=f"prompt {number}",
            attachments=[],
        )
        vars(msg).update(fields)
        self.messages.append(msg)
        return msg

    async def history(self, *, after, oldest_first, limit):
        self.assertTrue(oldest_first)
        if self.error:
            raise OSError()
        for msg in [m for m in self.messages if m.id > after.id][:limit]:
            yield msg

    async def finish(self):
        await asyncio.gather(*list(self.m.tasks.values()))

    async def test_restart_restores_gap_even_after_newer_gateway_delivery(self):
        self.message(1)
        live = self.message(2)
        await self.client.on_message(live)
        await self.finish()
        await self.client.close()
        self.open()
        self.assertEqual(await self.client.inbox.scan(), 1)
        await self.finish()
        await self.client.on_message(live)
        self.assertEqual(await self.client.inbox.scan(), 0)
        self.assertEqual([c.args[2] for c in self.run.await_args_list], ["prompt 2", "prompt 1"])
        self.assertFalse(self.m.db.execute("SELECT 1 FROM discord_receipts").fetchone())

    async def test_lost_start_delivery_keeps_prompt_for_retry(self):
        self.send.side_effect = OSError("offline")
        await self.client.on_message(self.message(1))
        await self.finish()
        self.run.assert_not_awaited()
        self.assertEqual(self.m.pending(4), ["prompt 1"])
        self.send.side_effect = None
        await self.client.inbox.scan()
        await self.finish()
        self.run.assert_awaited_once()
        self.assertFalse(self.m.pending_count())

    async def test_resend_after_outage_and_restart_retries_only_delivery(self):
        del self.client.card  # Use the real Discord card with a mocked thread.

        async def offline(content, **kwargs):
            if "done" in content:
                raise TimeoutError
            return Mock(spec=discord.Message)

        self.thread.send.side_effect = offline
        await self.client.on_message(self.message(1))
        await self.finish()
        self.assertIn("/resend", self.m.status(4))
        await self.client.close()
        self.open()
        self.assertIn(4, await self.m.recover(self.client))
        self.thread.send.side_effect = None
        interaction = SimpleNamespace(
            channel=self.thread,
            guild_id=1,
            user=Mock(id=3, bot=False),
            response=AsyncMock(),
            edit_original_response=AsyncMock(),
        )
        resend = self.client.tree.get_command("resend", guild=discord.Object(id=1)).callback
        await resend(interaction)
        self.assertEqual(self.thread.send.await_args.args[0], "**🔷 Codex**\ndone")
        self.assertFalse(self.thread.send.await_args.kwargs["allowed_mentions"].users)
        self.assertIsNone(self.m.pending_delivery(4))
        self.assertNotIn("/resend", self.m.status(4))
        self.run.assert_awaited_once()

    async def test_failure_keeps_pending_replies_for_review(self):
        self.run.side_effect = OSError()
        await self.client.on_message(self.message(1))
        await self.client.on_message(self.message(2))
        await self.finish()
        self.assertEqual(self.m.pending(4), ["prompt 2"])
        await self.client.inbox.scan()
        self.run.assert_awaited_once()

    async def test_replayed_gateway_event_waits_for_history_order(self):
        await self.client.on_disconnect()
        self.message(1)
        await self.client.on_message(self.message(2))
        self.assertFalse(self.m.tasks)
        await self.client.on_resumed()
        await self.client.inbox.scan()
        await self.finish()
        self.assertEqual([c.args[2] for c in self.run.await_args_list], ["prompt 1", "prompt 2"])

    async def test_stop_and_redirect_preserve_unsent_batch(self):
        upload = SimpleNamespace(filename="a.txt", size=5, read=AsyncMock(return_value=b"hello"))
        await self.client.on_message(self.message(1, content="!add", attachments=[upload]))
        interaction = SimpleNamespace(
            channel=self.thread,
            guild_id=1,
            user=SimpleNamespace(id=3, bot=False),
            response=AsyncMock(),
            edit_original_response=AsyncMock(),
        )
        for name, args in (("stop", ()), ("redirect", ("replacement",))):
            command = self.client.tree.get_command(name, guild=self.client.guild_scope)
            await command.callback(interaction, *args)
            await self.finish()
        self.run.assert_awaited_once()
        self.assertEqual(self.run.await_args.args[2], "replacement")
        self.base = self.m.cursor(4)
        await self.client.on_message(self.message(2, content="!send inspect"))
        await self.finish()
        self.assertEqual(self.run.await_count, 2)
        self.assertIn("hello", self.run.await_args.args[2])
        self.assertFalse(self.m.db.execute("SELECT 1 FROM staged_files").fetchone())

    async def test_failed_add_shows_remaining_batch(self):
        self.m.stage_files(4, self.base + 1, [("a.txt", b"ok")])
        bad = SimpleNamespace(filename="bad.txt", size=0, read=AsyncMock(return_value=b""))
        await self.client.on_message(self.message(2, content="!add", attachments=[bad]))
        self.assertIn(
            "Group skipped. Files still staged in this thread: 1", self.send.await_args.args[0]
        )
        self.assertEqual(self.m.staged_count(4), 1)
        self.run.assert_not_awaited()

    async def test_batch_across_restart_and_replay(self):
        def upload(name, data=b"content"):
            return SimpleNamespace(filename=name, size=len(data), read=AsyncMock(return_value=data))

        first = self.message(
            1, content="!add", attachments=[upload(f"doc [{i}].tex") for i in range(10)]
        )
        await self.client.on_message(first)
        await self.client.on_message(first)
        self.run.assert_not_awaited()
        self.assertIn("Staged 10/100 files", self.send.await_args.args[0])
        await self.client.close()
        self.open()
        await self.client.on_message(
            self.message(
                2,
                content="!add",
                attachments=[
                    upload("report.pdf", b"%PDF\x00binary"),
                    upload("report.pdf", b"\xffnontext"),
                    upload("big.csv", b"X" * 70000),
                ],
            )
        )
        self.assertIn("Staged 13/100 files", self.send.await_args.args[0])
        self.run.assert_not_awaited()
        self.m.begin_drain()
        await self.client.on_message(self.message(3, content="!send compare everything"))
        self.assertEqual(self.m.pending_count(4), 1)
        self.assertFalse(self.m.db.execute("SELECT 1 FROM staged_files").fetchone())
        await self.client.close()
        self.open()
        paths = []

        async def inspect(*args, **opts):
            self.assertTrue(args[2].startswith("compare everything"))
            manifest = json.loads(args[2].splitlines()[-1])
            self.assertEqual(len(manifest), 13)
            self.assertEqual(manifest[0]["filename"], "doc [0].tex")
            paths.extend(Path(entry["path"]) for entry in manifest[-3:])
            self.assertEqual(
                [p.read_bytes() for p in paths], [b"%PDF\x00binary", b"\xffnontext", b"X" * 70000]
            )
            return "sid", "ok"

        self.run.side_effect = inspect
        await self.client.inbox.scan()
        await self.finish()
        self.run.assert_awaited_once()
        self.assertEqual(len(paths), 3)
        self.assertFalse(any(path.exists() for path in paths))
        self.assertEqual(self.m.pending_count(4), 0)
        self.assertEqual(await self.client.inbox.scan(), 0)

    async def test_large_images_across_staged_groups(self):
        image = b"\xff\xd8\xff" + bytes(8 * 1024 * 1024)
        files = [(f"{n}.jpg", image) for n in range(5)]
        self.m.stage_files(4, self.base + 1, files[:3])
        self.m.stage_files(4, self.base + 2, files[3:])
        self.assertEqual(self.m.staged_prompt(4, self.base + 3, "review").files, files)

    async def test_delayed_submission_never_consumes_later_files(self):
        self.m.stage_files(4, self.base + 1, [("old.txt", b"old")])
        self.m.stage_files(4, self.base + 3, [("new.txt", b"new")])
        self.m.begin_drain()
        await self.client.inbox.accept(self.message(2, content="!send review"), recovered=True)
        self.assertEqual(self.m.pending(4)[0].files, [("old.txt", b"old")])
        self.assertEqual(
            self.m.staged_prompt(4, self.base + 4, "next").files, [("new.txt", b"new")]
        )

    async def test_batch_failure_and_clear_do_not_launch(self):
        f = SimpleNamespace(filename="a.py", size=1, read=AsyncMock(return_value=b"a"))
        await self.client.on_message(self.message(1, content="!add", attachments=[f]))
        await self.client.on_message(self.message(2, content="!add", attachments=[f] * 11))
        submit = self.message(3, content="!send inspect")
        self.assertEqual(len(self.m.staged_prompt(4, submit.id, "inspect").files), 1)
        with patch.object(self.m, "_insert", side_effect=sqlite3.OperationalError()):
            await self.client.on_message(submit)
        self.assertFalse(self.m.seen(4, submit.id))
        self.assertEqual(len(self.m.staged_prompt(4, submit.id, "inspect").files), 1)
        await self.client.on_message(self.message(4, content="!clearfiles"))
        await self.client.on_message(self.message(5, content="!send"))
        self.assertIn("No staged files", self.send.await_args.args[0])
        self.run.assert_not_awaited()

    async def test_private_commands(self):
        i = SimpleNamespace(
            channel=self.parent,
            guild_id=1,
            user=Mock(id=3, bot=False),
            response=AsyncMock(),
            edit_original_response=AsyncMock(),
        )

        def cmd(name):
            return self.client.tree.get_command(name, guild=self.client.guild_scope).callback

        i.user.id = 5
        await cmd("awake")(i, enabled=False)
        self.assertTrue(self.m.power.enabled)
        i.user.id = 3
        await cmd("awake")(i, enabled=False)
        self.assertFalse(self.m.power.enabled)
        self.message(1)
        await cmd("recover")(i)
        await self.finish()
        self.run.assert_awaited_once()
        await cmd("health")(i)
        text = i.edit_original_response.await_args.kwargs["content"]
        self.assertIn("1 recovered", text)
        self.assertIn("disabled", text)

    async def test_live_delivery_races_scan(self):
        msg = self.message(1)
        await asyncio.gather(
            self.client.inbox.scan(), self.client.on_message(msg), self.client.on_message(msg)
        )
        await self.finish()
        self.run.assert_awaited_once()

    async def test_receipt_and_backlog_are_atomic(self):
        msg = self.message(1)
        with patch.object(self.m, "_insert", side_effect=sqlite3.OperationalError()):
            await self.client.on_message(msg)
        self.assertFalse(self.m.seen(4, msg.id))
        self.assertEqual(await self.client.inbox.scan(), 1)
        await self.finish()
        self.run.assert_awaited_once()

    async def test_retry_permissions_filter_and_order(self):
        self.message(1, author=SimpleNamespace(id=9, bot=False))
        self.message(2, webhook_id=8)
        self.message(3, author=SimpleNamespace(id=3, bot=True))
        self.message(4)
        self.message(5, type=discord.MessageType.reply)
        self.error = True
        await self.client.inbox.scan()
        self.assertEqual(self.client.inbox.failed, {4})
        self.error = False
        self.thread.locked = True
        await self.client.inbox.scan()
        self.assertEqual(self.m.cursor(4), self.base)
        self.thread.locked = False
        self.assertEqual(await self.client.inbox.scan(), 2)
        await self.finish()
        self.assertEqual([c.args[2] for c in self.run.await_args_list], ["prompt 4", "prompt 5"])

    async def test_interrupted_work_is_held(self):
        self.m.record(4, "Running")
        self.message(1)
        await self.client.close()
        self.open()
        await self.client.inbox.scan()
        self.assertFalse(self.m.tasks)
        self.assertEqual(self.m.pending(4), ["prompt 1"])
        await self.client.close()
        self.open()
        await self.m.recover(self.client)
        self.assertFalse(self.m.tasks)
        self.m.resume_queue(4)
        await self.finish()
        self.run.assert_awaited_once()

    async def test_resumed_wakes_watch_and_termination_cleans_up(self):
        await self.client.on_resumed()
        self.assertTrue(self.client.inbox.wake.is_set())
        await self.client.on_message(self.message(1))
        await self.finish()
        await self.m.terminate(4)
        self.assertIsNone(self.m.cursor(4))
        self.assertFalse(self.m.db.execute("SELECT 1 FROM discord_receipts").fetchone())
        self.assertEqual(await self.client.inbox.scan(), 0)

    async def test_stalled_api_recycles_only_idle_supervised_worker(self):
        inbox = self.client.inbox
        admin = self.client.maintenance
        admin.control = self.root
        inbox.last_http = float("-inf")
        self.client.fetch_channel = AsyncMock(side_effect=TimeoutError())
        active = asyncio.Event()
        self.m.tasks[4] = asyncio.create_task(active.wait())
        ticks = 0

        async def tick(seconds):
            nonlocal ticks
            ticks += 1
            self.assertLessEqual(ticks, 3)
            self.assertFalse(self.m.draining)
            if ticks == 3:
                self.assertEqual(inbox.probe_failures, 2)
                active.set()
                await self.m.tasks.pop(4)

        with patch("nightwire.recovery.asyncio.sleep", side_effect=tick):
            self.client.watchdog = asyncio.create_task(inbox.watchdog())
            await asyncio.wait_for(self.client.watchdog, 2)
        self.assertEqual(admin.exit_code, 76)
        self.assertTrue(self.m.closed)
        self.assertEqual(self.client.fetch_channel.await_count, 3)

    async def test_probe_skips_healthy_history_and_resets_on_recovery(self):
        inbox = self.client.inbox
        self.client.fetch_channel = AsyncMock(side_effect=[TimeoutError(), self.parent])
        await inbox.check_connection()
        self.client.fetch_channel.assert_not_awaited()
        inbox.last_http = float("-inf")
        await inbox.check_connection()
        self.assertEqual(inbox.probe_failures, 1)
        self.assertIn("Discord API", inbox.status())
        await inbox.check_connection()
        self.assertEqual(inbox.probe_failures, 0)
        inbox.last_http = float("-inf")
        inbox.probe_failures = 1
        await inbox.scan()
        self.assertEqual(inbox.probe_failures, 0)

    async def test_history_timeouts_summarized_and_cursor_preserved(self):
        self.m.bind(5, "codex", self.root, mode="read")
        inbox = self.client.inbox
        with (
            patch.object(inbox, "scan_thread", side_effect=TimeoutError()),
            self.assertLogs("nightwire.recovery", "WARNING") as logs,
        ):
            await inbox.scan()
        self.assertEqual(len(logs.output), 1)
        self.assertIn("2 thread(s) (TimeoutError)", logs.output[0])
        self.assertEqual(self.m.cursor(4), self.base)
        self.assertEqual(inbox.failed, {4, 5})
        self.assertEqual(inbox.probe_failures, 0)

    async def test_slow_history_does_not_block_other_threads(self):
        inbox = self.client.inbox
        fast = asyncio.Event()
        self.m.bind(5, "codex", self.root, mode="read")

        async def check(tid):
            if tid == 4:
                await fast.wait()
                raise TimeoutError()
            fast.set()

        with (
            patch.object(self.m, "thread_ids", return_value=[4, 5]),
            patch.object(inbox, "scan_thread", side_effect=check),
        ):
            await asyncio.wait_for(inbox.scan(), 2)
        self.assertEqual(inbox.failed, {4})
        self.assertTrue(fast.is_set())

    async def test_missed_replies_after_failure_all_held_once(self):
        self.m.record(4, "Failed")
        for n in range(1, 11):
            self.message(n)
        self.assertEqual(await self.client.inbox.scan(), 10)
        self.assertEqual(await self.client.inbox.scan(), 0)
        self.assertEqual(self.m.pending_count(4), 10)
        self.run.assert_not_awaited()

    async def test_slow_message_processing_is_outside_history_deadline(self):
        clock = asyncio.get_running_loop()
        now = clock.time
        elapsed = 0
        self.message(1)

        async def slow(*args, **kwargs):
            nonlocal elapsed
            elapsed = 120
            for _ in range(3):
                await asyncio.sleep(0)
            return "processed"

        with (
            patch("nightwire.recovery.with_attachments", side_effect=slow),
            patch.object(clock, "slow_callback_duration", float("inf")),
            patch.object(clock, "time", side_effect=lambda: now() + elapsed),
        ):
            self.assertEqual(await self.client.inbox.scan(), 1)
            await self.finish()
        self.run.assert_awaited_once()
