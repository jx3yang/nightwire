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
        tmp = TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.folder = Path(tmp.name)
        self.path = self.folder / "sessions.sqlite"
        self.config = Config(1, 2, 3, {"app": self.folder})
        self.open()
        self.send = AsyncMock()
        mock = patch("nightwire.manager.runners.run", return_value=("abc", "answer"))
        self.run = mock.start()
        self.addCleanup(mock.stop)

    def open(self):
        self.manager = Manager(self.config, self.path)
        self.addAsyncCleanup(self.manager.close)

    async def start(self):
        await self.manager.start(1, "codex", "app", "first", self.send)
        return self.manager.tasks[1]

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

    async def test_same_directory_writers_overlap_up_to_capacity(self):
        self.manager.config = Config(1, 2, 3, {"app": self.folder}, frozenset({"app"}))
        started = asyncio.Queue()
        release = asyncio.Event()

        async def hold(agent, folder, prompt, session, emit, **kwargs):
            self.assertTrue(kwargs["writable"])
            started.put_nowait(prompt)
            await release.wait()
            return session or f"session-{prompt}", "done"

        self.run.side_effect = hold
        for tid in range(1, 6):
            await self.manager.start(tid, "codex", "app", str(tid), self.send)
        await self.manager.reply(1, "follow-up", self.send)
        tasks = list(self.manager.tasks.values())
        try:
            async with asyncio.timeout(2):
                first = {await started.get() for _ in range(4)}
            self.assertEqual(first, {"1", "2", "3", "4"})
            self.assertTrue(started.empty())
            self.assertIn("waiting for a free slot", self.manager.status(5))
            self.assertEqual(self.manager.pending_count(1), 1)
        finally:
            release.set()
            await asyncio.gather(*tasks)
        self.assertEqual({started.get_nowait(), started.get_nowait()}, {"5", "follow-up"})
        follow = next(c for c in self.run.await_args_list if c.args[2] == "follow-up")
        self.assertEqual(follow.args[3], "session-1")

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

    async def test_scope_change(self):
        await (await self.start())
        await self.manager.close()
        self.config = Config(1, 2, 3, {"app": self.folder}, frozenset(["app"]))
        self.open()
        with self.assertRaises(UserError):
            await self.manager.reply(1, "next", self.send)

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
