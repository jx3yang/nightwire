import asyncio
import unittest
from pathlib import Path
from tempfile import TemporaryDirectory
from types import SimpleNamespace
from unittest.mock import AsyncMock, Mock, patch

import discord

from nightwire.clockwork import tick
from nightwire.config import Config
from nightwire.controls import Card, Decision
from nightwire.manager import Manager, UserError
from nightwire.runners import RunnerError


class Workflows(unittest.IsolatedAsyncioTestCase):
    def setUp(self):
        self.state_folder = Path(self.enterContext(TemporaryDirectory())).resolve()
        tmp = TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.config = Config(1, 2, 3, codex_steering=False)
        self.path = self.state_folder / "db"
        self.open()
        mock = patch("nightwire.manager.runners.run", return_value=("abc", "answer"))
        self.run = mock.start()
        self.addCleanup(mock.stop)
        self.send = AsyncMock()
        self.channel = Mock(spec=discord.TextChannel, id=2)
        self.channel.guild = Mock(id=1)
        self.channel.permissions_for.return_value.view_channel = False
        self.channel.send = AsyncMock()
        self.thread = Mock(spec=discord.Thread, id=4, locked=False)
        self.thread.parent = self.channel
        self.thread.send = AsyncMock()

    def open(self):
        self.m = Manager(self.config, self.path)
        self.addAsyncCleanup(self.m.close)

    async def test_swarm_compare_parallel_and_read_only(self):
        both = asyncio.Event()

        async def answer(agent, *args, **kwargs):
            if self.run.await_count == 2:
                both.set()
            await asyncio.wait_for(both.wait(), 1)
            return agent, agent.upper()

        self.run.side_effect = answer
        await self.m.start(4, "codex", self.root, "plan", self.send, strategy="compare")
        await self.m.tasks[4]
        self.assertEqual(self.m._thread(4)["session"], "codex")
        self.assertEqual([c.kwargs["writable"] for c in self.run.await_args_list], [False, False])
        for name in ("CODEX", "CLAUDE"):
            self.assertIn(name, self.send.await_args.args[0])

    async def test_review_independent_and_preserves_lead_on_failure(self):
        self.run.side_effect = [("lead-id", "fixed it"), RunnerError("unavailable")]
        await self.m.start(4, "codex", self.root, "fix", self.send, strategy="review")
        await self.m.tasks[4]
        lead, peer = self.run.await_args_list
        self.assertTrue(lead.kwargs["writable"])
        self.assertFalse(peer.kwargs["writable"])
        self.assertIsNone(peer.args[3])
        self.assertIn("fixed it", peer.args[2])
        self.assertEqual(self.m._thread(4)["session"], "lead-id")
        self.assertIn("Failed", self.m.board(inbox=True)[0])

    async def test_preferences_and_session_binding(self):
        self.m.bind(4, "codex", self.root, session="sid")
        with self.assertRaises(UserError):
            self.m.bind(5, "codex", self.root, session="sid")
        with self.assertRaises(UserError):
            self.m.tune(4, model="--bad")
        self.m.tune(4, persona="reviewer", model="demo", effort="high", notify=True)
        await self.m.close()
        self.open()
        await self.m.reply(4, "review", self.send)
        await self.m.tasks[4]
        self.assertIn("Review for correctness", self.run.await_args.args[2])
        self.assertEqual(
            self.run.await_args.kwargs, {"model": "demo", "effort": "high", "writable": False}
        )
        self.assertTrue(self.m.prefs(4)["notify"])

    async def test_explicit_mute_survives_restart_and_other_settings(self):
        from nightwire.state import notify_setting

        self.m.bind(4, "codex", self.root, mode="read")
        self.assertIn("pings completion only", self.m.settings(4))
        self.assertIsNone(notify_setting(self.m.prefs(4)))
        self.assertIn("pings off", self.m.tune(4, notify=False))
        self.m.tune(4, effort="high")
        await self.m.close()
        self.open()
        self.assertIs(notify_setting(self.m.prefs(4)), False)
        self.assertIn("pings on", self.m.tune(4, notify=True))
        self.assertIs(notify_setting(self.m.prefs(4)), True)

    async def test_tuning_uses_the_same_options_as_the_runner(self):
        self.m.bind(4, "codex", self.root, mode="read")
        self.m.bind(5, "claude", self.root, mode="read")
        for level in ("none", "minimal", "xhigh"):
            self.m.tune(4, effort=level)
            self.assertEqual(self.m.prefs(4)["effort"], level)
        self.m.tune(5, model="demo[1m]", effort="max")
        for tid, level in [(4, "max"), (5, "minimal")]:
            with self.assertRaises(UserError):
                self.m.tune(tid, effort=level)

    async def test_long_recurring_schedule_still_needs_explicit_count(self):
        self.m.bind(4, "codex", self.root, mode="read")
        self.m.schedule(4, "x" * 2100, 900, 86400, 365)
        self.assertEqual(next(self.m.due(900))["remaining"], 365)
        for period, count in [(0, 2), (86400, 0)]:
            with self.assertRaises(UserError):
                self.m.schedule(4, "invalid", 900, period, count)

    async def test_schedule_restart_safety_and_no_burst(self):
        self.m.bind(4, "claude", self.root, mode="read")
        self.m.bind(5, "codex", self.root)
        with self.assertRaises(UserError):
            self.m.schedule(5, "check", 900, 0, 1)
        self.m.schedule(4, "check", 900, 86400, 2)
        await self.m.close()
        self.open()
        client = SimpleNamespace(
            config=self.config, manager=self.m, get_channel={2: self.channel, 4: self.thread}.get
        )
        self.channel.permissions_for.return_value.view_channel = True
        await tick(client, 900)
        self.assertFalse(self.m.tasks)
        self.channel.permissions_for.return_value.view_channel = False
        await tick(client, 180000)
        await self.m.tasks[4]
        self.assertEqual(len(list(self.m.due(180000))), 0)
        self.assertEqual(self.run.await_count, 1)
        await tick(client, 270000)
        await self.m.tasks[4]
        self.assertEqual(self.run.await_count, 2)
        self.assertFalse(list(self.m.due(999999)))

    async def test_digest_once_per_day(self):
        self.m.db.execute("INSERT INTO digest VALUES ('3',6,0)")
        client = SimpleNamespace(
            config=self.config, manager=self.m, get_channel=lambda _: self.channel
        )
        for hour in (5, 6, 7):
            await tick(client, 86400 + 3600 * hour)
        self.channel.send.assert_awaited_once()

    async def test_buttons_owner_and_task_scope(self):
        self.m.bind(4, "codex", self.root, mode="read")
        card = Card(self.thread, self.config, self.m)
        card.task = asyncio.create_task(asyncio.sleep(60))
        self.m.tasks[4] = card.task
        i = SimpleNamespace(
            channel_id=4,
            channel=self.thread,
            user=SimpleNamespace(id=5, bot=False),
            response=AsyncMock(),
        )
        view = Decision(card, ["Deny", "Allow once"])
        self.assertFalse(await view.interaction_check(i))
        i.user.id = 3
        self.assertTrue(await view.interaction_check(i))
        await view.children[0].callback(i)
        await view.children[1].callback(i)
        self.assertEqual(view.selected, "Deny")
        card.done = True
        self.assertFalse(await view.interaction_check(i))

    async def test_active_question_is_visible_in_inbox(self):
        self.m.config = Config(1, 2, 3)

        async def question(*args, ask, **kwargs):
            self.assertEqual(await ask("choose", ["ok"]), "ok")
            return "sid", "finished"

        async def answer(*args):
            self.assertIn("Needs input", self.m.board(inbox=True)[0])
            return "ok"

        self.send.ask.side_effect = answer
        with patch("nightwire.interactive.run", side_effect=question):
            await self.m.start(4, "codex", self.root, "test", self.send, mode="read")
            await self.m.tasks[4]
        self.assertFalse(self.m.board(inbox=True))
        self.assertIn("Done", self.m.board()[0])

    async def test_one_writer_at_a_time_within_a_thread(self):
        running = 0
        max_running = 0

        async def work(*args, **kwargs):
            nonlocal running, max_running
            running += 1
            max_running = max(running, max_running)
            await asyncio.sleep(0.01)
            running -= 1
            return "sid", "done"

        self.run.side_effect = work
        await self.m.start(4, "codex", self.root, "work", self.send)
        await self.m.reply(4, "next", self.send)
        await self.m.tasks[4]
        self.assertEqual(self.run.await_count, 2)
        self.assertEqual(max_running, 1)

    async def test_compare_resumes_both_agents(self):
        self.run.side_effect = [("a", "one"), ("b", "two"), ("a", "three"), ("b", "four")]
        await self.m.start(
            4, "codex", self.root, "compare", self.send, strategy="compare", mode="read"
        )
        await self.m.tasks[4]
        await self.m.close()
        self.open()
        self.assertTrue(self.m.bound("b"))
        await self.m.reply(4, "follow-up", self.send)
        await self.m.tasks[4]
        self.assertEqual(
            [call.args[3] for call in self.run.await_args_list], [None, None, "a", "b"]
        )
        await self.m.reset(4)
        self.assertFalse(self.m.bound("a"))
        self.assertFalse(self.m.bound("b"))

    async def test_screenshot_scope(self):
        from nightwire.media import claude_content
        from nightwire.presentation import AttachmentError, with_attachments

        data = b"\x89PNG\r\n\x1a\nfixture"
        f = SimpleNamespace(filename="pic.png", read=AsyncMock(return_value=data), size=len(data))
        prompt = await with_attachments("review", [f])
        paths = []

        async def run(*args, image_path, **kwargs):
            self.assertEqual(image_path.read_bytes(), data)
            self.assertEqual(
                claude_content("review", image_path)[0]["source"]["media_type"], "image/png"
            )
            paths.append(image_path)
            return "id", "answer"

        self.run.side_effect = run
        self.m.bind(4, "codex", self.root, mode="read")
        await self.m.reply(4, prompt, self.send)
        await self.m.tasks[4]
        self.assertFalse(paths[0].exists())
        await self.m.reply(4, await with_attachments("  ", [f]), self.send)
        await self.m.tasks[4]
        self.assertEqual(self.run.await_args.args[2], "[Image attached without a caption.]")
        self.assertFalse(paths[1].exists())
        f.read.return_value = b"fake"
        with self.assertRaises(AttachmentError):
            await with_attachments("review", [f])

    async def test_worktree_status(self):
        import subprocess

        from nightwire.changes import changes

        folder = self.root / "repo"
        subprocess.run(["git", "init", "-q", str(folder)], check=True)
        (folder / "README.md").write_text("private text")
        result = await changes(folder)
        self.assertIn("README.md", result)
        self.assertNotIn("private text", result)

    async def test_approval_mode_cannot_silently_downgrade(self):
        self.m.bind(4, "codex", self.root, mode="ask")
        await self.m.close()
        self.open()
        self.assertEqual(self.m.permission_mode(self.m._thread(4)), "ask")

    async def test_discord_round_trip_with_real_manager(self):
        from datetime import UTC, datetime

        from nightwire.discord_bot import create_client

        client = create_client(self.config, self.m)
        self.addAsyncCleanup(client.close)
        self.channel.create_thread.return_value = self.thread
        self.thread.mention = "<#4>"
        user = SimpleNamespace(id=3, bot=False)
        interaction = SimpleNamespace(
            channel=self.channel,
            guild_id=1,
            user=user,
            created_at=datetime.now(UTC),
            response=AsyncMock(),
            edit_original_response=AsyncMock(),
        )
        commands = {c.name: c for c in client.tree.get_commands(guild=client.guild_scope)}
        for command in commands.values():
            schema = command.to_dict(client.tree)
            self.assertLessEqual(len(schema["description"]), 100)
            for option in schema.get("options", []):
                self.assertLessEqual(len(option["description"]), 100)
        folder = TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.enterContext(patch("nightwire.paths.projects", return_value=Path(folder.name).resolve() / "Projects"))
        (Path(folder.name) / "Projects").mkdir()
        home = patch.object(Path, "home", return_value=Path(folder.name))
        home.start()
        self.addCleanup(home.stop)
        await commands["ask"].callback(interaction, "hello", "codex", notify=True, write=False)
        await self.m.tasks[4]
        self.assertTrue(self.m.prefs(4)["notify"])
        await client.on_message(
            SimpleNamespace(
                author=user,
                channel=self.thread,
                webhook_id=None,
                content="continue",
                attachments=[],
                type=discord.MessageType.reply,
            )
        )
        await self.m.tasks[4]
        self.assertEqual(self.run.await_args.args[2:4], ("continue", "abc"))
        await commands["board"].callback(interaction)
        self.assertIn("Done", interaction.edit_original_response.await_args.kwargs["content"])
        interaction.channel = self.thread
        await commands["schedule"].callback(interaction, "check", 5)
        self.assertIn("Next run", interaction.edit_original_response.await_args.kwargs["content"])
        await commands["reset"].callback(interaction)
        self.assertIsNone(self.m._thread(4)["session"])
        self.assertFalse(list(self.m.due(9999999999)))

    async def test_id_only_resume_and_duplicate(self):
        from uuid import uuid4

        from nightwire.discord_bot import create_client
        from nightwire.history import SavedSession

        client = create_client(self.config, self.m)
        self.addAsyncCleanup(client.close)
        self.channel.create_thread.return_value = self.thread
        self.thread.mention = "<#4>"
        i = SimpleNamespace(
            channel=self.channel,
            guild_id=1,
            user=SimpleNamespace(id=3, bot=False),
            response=AsyncMock(),
            edit_original_response=AsyncMock(),
        )
        cmd = client.tree.get_command("resume", guild=client.guild_scope)
        self.assertEqual([p.name for p in cmd.parameters if p.required], ["session"])
        sid = str(uuid4())
        with patch("nightwire.history.locate", return_value=SavedSession(sid, "codex", self.root)):
            await cmd.callback(i, sid)
            self.assertEqual(self.m._thread(4)["session"], sid)
            await cmd.callback(i, sid)
            self.channel.create_thread.assert_awaited_once()
            self.assertIn("<#4>", i.edit_original_response.await_args.kwargs["content"])
            self.assertEqual(self.m._thread(4)["cwd"], str(self.root))
            await self.m.reply(4, "continue", self.send)
            await self.m.tasks[4]
            self.assertEqual(self.run.await_args.args[3], sid)

    async def test_explicit_read_only_resume_and_reset_preserve_folder(self):
        from uuid import uuid4

        from nightwire.history import SavedSession

        with TemporaryDirectory() as tmp:
            cwd = Path(tmp).resolve()
            saved = SavedSession(str(uuid4()), "codex", cwd)
            self.m.bind(4, "codex", cwd, session=saved.id, saved=saved, mode="read")
            await self.m.close()
            self.open()
            await self.m.reply(4, "continue", self.send)
            await self.m.tasks[4]
            self.assertEqual(self.run.await_args.args[1], cwd)
            self.assertFalse(self.run.await_args.kwargs["writable"])
            await self.m.reset(4)
            self.assertEqual(self.m._thread(4)["cwd"], str(cwd))
