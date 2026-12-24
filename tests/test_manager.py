import asyncio
import unittest
from pathlib import Path
from tempfile import TemporaryDirectory
from unittest.mock import AsyncMock, patch

from nightwire.config import Config
from nightwire.manager import Manager, UserError
from nightwire.runners import RunnerError


class ManagerTests(unittest.IsolatedAsyncioTestCase):
    def setUp(self):
        self.state_folder = Path(self.enterContext(TemporaryDirectory())).resolve()
        tmp = TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.folder = Path(tmp.name)
        self.path = self.state_folder / "sessions.sqlite"
        self.config = Config(1, 2, 3, codex_steering=False)
        self.open()
        self.send = AsyncMock()
        mock = patch("nightwire.manager.runners.run", return_value=("abc", "answer"))
        self.run = mock.start()
        self.addCleanup(mock.stop)

    def open(self):
        self.manager = Manager(self.config, self.path)
        self.addAsyncCleanup(self.manager.close)

    async def start(self):
        await self.manager.start(1, "codex", self.folder, "first", self.send, mode="read")
        return self.manager.tasks[1]

    async def test_completed_turn_survives_delivery_timeout_and_restart(self):
        async def send(text):
            if text == "answer":
                raise TimeoutError

        self.send.side_effect = send
        task = await self.start()
        await self.manager.reply(1, "pending", self.send)
        await task
        self.assertIn("/resend", self.manager.status(1))
        self.assertEqual(self.manager.pending_count(1), 1)
        await self.manager.close()
        self.open()
        pending = self.manager.pending_delivery(1)
        self.assertEqual(pending["answer"], "answer")
        self.assertEqual(self.manager._thread(1)["session"], "abc")
        self.manager.acknowledge_delivery(1, pending["id"] + 1)
        self.assertIsNotNone(self.manager.pending_delivery(1))
        self.manager.acknowledge_delivery(1, pending["id"])
        self.assertIsNone(self.manager.pending_delivery(1))
        self.assertEqual(self.run.await_count, 1)

    async def test_order_restart_and_reset(self):
        task = await self.start()
        await self.manager.reply(1, "second", self.send)
        await task
        await self.manager.close()
        self.open()
        await self.manager.reply(1, "third", self.send)
        await self.manager.tasks[1]
        await self.manager.reset(1)
        await self.manager.reply(1, "fourth", self.send)
        await self.manager.tasks[1]
        self.assertEqual(
            [c.args[2:4] for c in self.run.await_args_list],
            [("first", None), ("second", "abc"), ("third", "abc"), ("fourth", None)],
        )
        self.assertFalse(self.run.await_args.kwargs["writable"])

    async def test_independent_writers_start_without_waiting_for_other_threads(self):
        started = asyncio.Queue()
        release = asyncio.Event()

        async def hold(agent, folder, prompt, session, emit, **kwargs):
            self.assertTrue(kwargs["writable"])
            started.put_nowait(prompt)
            await release.wait()
            return session or f"session-{prompt}", "done"

        self.run.side_effect = hold
        tids = range(1, 13)
        for tid in tids:
            await self.manager.start(tid, "codex", self.folder, str(tid), self.send)
        await self.manager.reply(1, "follow-up", self.send)
        tasks = list(self.manager.tasks.values())
        try:
            async with asyncio.timeout(2):
                first = {await started.get() for _ in tids}
            self.assertEqual(first, {str(tid) for tid in tids})
            self.assertTrue(started.empty())
            self.assertEqual(self.manager.pending_count(1), 1)
        finally:
            release.set()
            await asyncio.gather(*tasks)
        self.assertEqual(started.get_nowait(), "follow-up")
        self.assertTrue(started.empty())
        follow = next(c for c in self.run.await_args_list if c.args[2] == "follow-up")
        self.assertEqual(follow.args[3], "session-1")

    async def test_active_turn_can_run_overnight(self):
        loop = asyncio.get_running_loop()
        clock = loop.time
        elapsed = 0

        async def overnight(*args, **kwargs):
            nonlocal elapsed
            elapsed = 8 * 3600
            # Let the event loop process timers due during the simulated run.
            for _ in range(3):
                await asyncio.sleep(0)
            return "overnight", "finished"

        self.run.side_effect = overnight
        with patch.object(loop, "time", side_effect=lambda: clock() + elapsed):
            await (await self.start())
        self.assertEqual(self.manager._thread(1)["session"], "overnight")
        self.assertIn("Done", self.manager.status(1))
        self.assertFalse(self.manager.power.active)

    async def test_stop(self):
        event = asyncio.Event()

        async def hang(*args, **kwargs):
            event.set()
            await asyncio.Future()

        self.run.side_effect = hang
        task = await self.start()
        await asyncio.wait_for(event.wait(), 1)
        await self.manager.reply(1, "pending", self.send)
        self.assertIn("1 queued", self.manager.status(1))
        with self.assertRaises(UserError):
            await self.manager.reset(1)
        await self.manager.stop(1)
        self.assertTrue(task.cancelled())
        self.assertIn("Idle", self.manager.status(1))
        self.run.assert_awaited_once()

    async def test_stop_before_start(self):
        await self.start()
        await self.manager.stop(1)
        self.assertFalse(self.manager.tasks)
        self.run.assert_not_awaited()

    async def test_explicit_read_survives_restart(self):
        await (await self.start())
        await self.manager.close()
        self.config = Config(1, 2, 3, codex_steering=False)
        self.open()
        self.assertFalse(self.manager._thread(1)["writable"])

    async def test_throttle_and_error(self):
        async def fail(agent, folder, prompt, session, emit, **kwargs):
            await emit("Checking")
            await emit("Checking")
            raise RunnerError("Login needed")

        self.run.side_effect = fail
        task = await self.start()
        await self.manager.reply(1, "pending", self.send)
        await task
        output = [call.args[0] for call in self.send.await_args_list]
        self.assertEqual(output.count("Checking"), 1)
        self.assertIn("Login needed", output[-1])
        self.run.assert_awaited_once()
