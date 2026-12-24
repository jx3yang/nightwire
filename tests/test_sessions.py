import json
import os
import tempfile
import unittest
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import AsyncMock, Mock, patch
from uuid import uuid4

import discord

from nightwire.config import Config
from nightwire.paths import PROJECTS
from nightwire.discord_bot import create_client
from nightwire.manager import Manager, UserError


class SessionTests(unittest.IsolatedAsyncioTestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.home = Path(tmp.name).resolve()
        env = patch.dict(os.environ, HOME=str(self.home), USERPROFILE=str(self.home))
        env.start()
        self.addCleanup(env.stop)
        self.enterContext(patch("nightwire.paths.projects", return_value=self.home / "Projects"))
        self.app = self.home / "app"
        self.app.mkdir()
        self.other = self.home / "other"
        self.other.mkdir()
        self.storage = self.home / "state"
        self.storage.mkdir()
        self.config = Config(1, 2, 3, codex_steering=False)
        self.manager = Manager(self.config, self.storage / "db")
        self.client = create_client(self.config, self.manager)
        self.addAsyncCleanup(self.client.close)
        self.channel = Mock(spec=discord.TextChannel, id=2)
        self.channel.guild = Mock(id=1)
        self.channel.permissions_for.return_value.view_channel = False
        self.thread = Mock(spec=discord.Thread, id=4, mention="<#4>")
        self.thread.parent = self.channel
        self.channel.create_thread.return_value = self.thread
        self.i = SimpleNamespace(
            channel=self.channel,
            guild_id=1,
            user=Mock(id=3, bot=False),
            response=AsyncMock(),
            edit_original_response=AsyncMock(),
        )
        self.command = self.client.tree.get_command(
            "sessions", guild=self.client.guild_scope
        ).callback
        self.folder = self.home / ".codex/sessions/2026/01/01"
        self.folder.mkdir(parents=True)

    def save(self, name, stamp=123, cwd=None):
        sid = str(uuid4())
        path = self.folder / f"rollout-test-{sid}.jsonl"
        path.write_text(
            json.dumps(
                {"type": "session_meta", "payload": {"id": sid, "cwd": str(cwd or self.app)}}
            )
            + '\n{"text":"PRIVATE PROMPT"}\n'
        )
        os.utime(path, (stamp, stamp))
        with (self.home / ".codex/session_index.jsonl").open("a") as f:
            print(json.dumps({"id": sid, "thread_name": name}), file=f)
        return sid

    def view(self):
        return self.i.edit_original_response.await_args.kwargs["view"]

    async def test_search_resume_then_reopen(self):
        sid = self.save("Login issue")
        self.save("Other")
        await self.command(self.i, query="LOGIN")
        self.i.response.defer.assert_awaited_once_with(ephemeral=True, thinking=True)
        view = self.view()
        self.assertIn("Login issue", view.content)
        self.assertIn(sid, view.content)
        for text in ["Other", "PRIVATE PROMPT", str(self.home)]:
            self.assertNotIn(text, view.content)
        self.assertTrue(await view.interaction_check(self.i))
        await view.children[0].callback(self.i)
        self.assertEqual(self.manager._thread(4)["session"], sid)
        self.assertFalse(self.manager.tasks)
        await self.command(self.i, query=sid[-8:])
        view = self.view()
        self.assertIn("<#4>", view.content)
        await view.children[0].callback(self.i)
        self.channel.create_thread.assert_awaited_once()
        self.assertIn("<#4>", self.i.edit_original_response.await_args.kwargs["content"])

    async def test_named_resume_preserves_existing_thread_and_access(self):
        self.enable_general()
        sid = self.save("Existing", cwd=self.projects)
        await self.resume(self.i, sid, write=True, name="Roblox")
        self.assertEqual(self.channel.create_thread.await_args.kwargs["name"], "Roblox")
        await self.resume(self.i, sid, name="Other")
        self.channel.create_thread.assert_awaited_once()
        self.thread.edit.assert_not_awaited()
        self.assertTrue(self.manager._thread(4)["writable"])

    async def test_named_picker_after_pagination(self):
        for i in range(6):
            self.save("Saved", i)
        await self.command(self.i, name="Sandbox")
        await self.view().children[-1].callback(self.i)
        page = self.i.response.edit_message.await_args.kwargs["view"]
        await page.children[0].callback(self.i)
        self.assertEqual(self.channel.create_thread.await_args.kwargs["name"], "Sandbox")

    async def test_pagination_and_filters(self):
        ids = [self.save("🎉" * 100, i) for i in range(7)]
        outside = self.save("Outside", 99, self.other)
        private = self.save("Blocked", 100, self.storage)
        await self.command(self.i)
        view = self.view()
        self.assertIn(outside, view.content)
        self.assertNotIn(private, view.content)
        await self.command(self.i, query="app")
        view = self.view()
        self.assertLessEqual(len(view.content.encode("utf-16-le")), 4000)
        self.assertNotIn(outside, view.content)
        self.assertIn(ids[-1], view.content)
        self.assertNotIn(ids[0], view.content)
        await view.children[-1].callback(self.i)
        page = self.i.response.edit_message.await_args.kwargs["view"]
        self.assertIn(ids[0], page.content)
        self.assertTrue(page.children[-1].disabled)
        self.assertTrue(view.is_finished())

    async def test_resume_autocomplete_includes_unregistered_folders(self):
        sid = self.save("Outside", cwd=self.other)
        self.save("Blocked", cwd=self.storage)
        self.i.namespace = SimpleNamespace(agent=None)
        cmd = self.client.tree.get_command("resume", guild=self.client.guild_scope)
        options = await cmd._params["session"].autocomplete(self.i, "")
        self.assertEqual([option.value for option in options], [sid])

    async def test_resume_autocomplete_limits_after_filtering(self):
        available = [self.save("Available", n) for n in range(26)]
        for n in range(23):
            sid = self.save("Linked", 100 + n)
            self.manager.bind(100 + n, "codex", self.app, session=sid)
        peer = self.save("Peer", 200)
        self.manager.db.execute("INSERT INTO peers VALUES ('100', ?)", (peer,))
        self.save("Private", 201, self.storage)
        self.i.namespace = SimpleNamespace(agent=None)
        cmd = self.client.tree.get_command("resume", guild=self.client.guild_scope)
        autocomplete = cmd._params["session"].autocomplete
        options = await autocomplete(self.i, "")
        self.assertEqual([option.value for option in options], list(reversed(available))[:25])
        options = await autocomplete(self.i, available[0])
        self.assertEqual([option.value for option in options], [available[0]])

    async def test_access_rechecked(self):
        self.save("Test")
        await self.command(self.i)
        view = self.view()
        self.i.user.id = 9
        self.assertFalse(await view.interaction_check(self.i))
        with patch("nightwire.history.browse") as browse:
            await self.command(self.i)
            self.i.user.id = 3
            self.channel.permissions_for.return_value.view_channel = True
            self.assertFalse(await view.interaction_check(self.i))
            await self.command(self.i)
            browse.assert_not_called()

    async def test_deleted_session_and_empty_list(self):
        self.save("old")
        await self.command(self.i)
        view = self.view()
        next(self.folder.glob("*.jsonl")).unlink()
        await view.children[0].callback(self.i)
        self.channel.create_thread.assert_not_called()
        await self.command(self.i)
        self.assertIn("No matching", self.i.edit_original_response.await_args.kwargs["content"])

    def writer(self, sid):
        folder = self.home / ".codex/thread-writer-locks"
        folder.mkdir(exist_ok=True)
        lock = (folder / f"{sid}.lock").open("a")
        if os.name == "nt":
            import msvcrt
            msvcrt.locking(lock.fileno(), msvcrt.LK_NBLCK, 1)
        else:
            import fcntl
            fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        return lock

    async def test_live_writer_prevents_resume_but_stale_file_does_not(self):
        sid = self.save("Terminal session", cwd=self.other)
        resume = self.client.tree.get_command("resume", guild=self.client.guild_scope).callback
        with self.writer(sid):
            await self.command(self.i)
            view = self.view()
            self.assertIn("Open in Codex", view.content)
            await view.children[0].callback(self.i)
            self.assertIn("/exit", self.i.edit_original_response.await_args.kwargs["content"])
            with self.assertRaisesRegex(UserError, "retry /resume"):
                await resume(self.i, sid)
            self.channel.create_thread.assert_not_called()
        await resume(self.i, sid)
        self.assertEqual(self.manager._thread(4)["session"], sid)
        with self.writer(sid):
            await resume(self.i, sid)
            message = self.i.edit_original_response.await_args.kwargs["content"]
            self.assertIn("/exit", message)
            self.assertIn("<#4>", message)
            with self.assertRaisesRegex(UserError, "resend"):
                await self.manager.reply(4, "hello", AsyncMock())
            self.assertFalse(self.manager.pending_count(4))
        with patch("nightwire.runners.run", return_value=(sid, "ok")) as run:
            await self.manager.reply(4, "hello", AsyncMock())
            await self.manager.tasks[4]
            self.assertEqual(run.await_args.args[3], sid)
        self.channel.create_thread.assert_awaited_once()

    async def test_terminal_claims_session_after_enqueue(self):
        sid = self.save("Terminal session")
        self.manager.bind(4, "codex", self.app, session=sid, mode="read")
        notify = AsyncMock()
        with patch("nightwire.runners.run", return_value=(sid, "ok")) as run:
            await self.manager.reply(4, "queued", notify)
            with self.writer(sid):
                await self.manager.tasks[4]
                run.assert_not_awaited()
                self.assertEqual(self.manager.pending(4), ["queued"])
                self.assertIn("/queue resume:True", notify.await_args.args[0])
            self.manager.resume_queue(4)
            await self.manager.tasks[4]
            run.assert_awaited_once()
            self.assertEqual(self.manager.pending_count(4), 0)

    def enable_general(self):

        self.projects = self.home / "Projects"
        self.projects.mkdir()
        self.manager.config = Config(1, 2, 3)
        self.client = create_client(self.manager.config, self.manager)
        self.addAsyncCleanup(self.client.close)
        self.client.get_channel = {4: self.thread}.get
        self.resume = self.client.tree.get_command("resume", guild=self.client.guild_scope).callback
        self.permissions = self.client.tree.get_command(
            "permissions", guild=self.client.guild_scope
        ).callback

    async def test_codex_default_preserves_read_only_and_overrides(self):

        self.enable_general()
        m = self.manager
        m.bind(5, "codex", self.projects)
        m.bind(6, "codex", self.projects, mode="read")
        m.bind(7, "codex", self.projects)
        m.bind(8, "claude", self.projects)
        m.permissions(7, "ask")
        self.assertEqual(m.permission_mode(m._thread(5)), "write")
        self.i.user.id = 99
        await self.permissions(self.i, "write", "codex-default")
        self.assertEqual(m.codex_default(), "write")
        self.i.user.id = 3
        await self.permissions(self.i, "write", "codex-default")
        self.assertEqual(
            [m.permission_mode(m._thread(i)) for i in range(5, 9)],
            ["write", "read", "ask", "write"],
        )
        sid = self.save("new", cwd=self.projects)
        await self.resume(self.i, sid)
        self.assertEqual(m.permission_mode(m._thread(4)), "write")
        m.permissions(4, "read")
        await self.resume(self.i, sid)
        self.assertFalse(m._thread(4)["writable"])
        m.bind(9, "codex", self.app, mode="read")
        self.assertFalse(m._thread(9)["writable"])
        await m.close()
        reopened = Manager(m.config, self.storage / "db")
        self.addAsyncCleanup(reopened.close)
        self.assertEqual(reopened.codex_default(), "write")
        self.assertEqual(reopened.permission_mode(reopened._thread(5)), "write")
        reopened.set_codex_default("ask")
        self.assertEqual(reopened.permission_mode(reopened._thread(5)), "ask")

    async def test_default_skips_busy_threads_until_retried(self):

        self.enable_general()
        m = self.manager
        m.set_codex_default("ask")
        m.bind(4, "codex", self.projects)
        with patch("nightwire.interactive.run", return_value=(str(uuid4()), "ok")) as run:
            await m.reply(4, "first", AsyncMock())
            self.assertIn("Skipped 1", m.set_codex_default("write"))
            await m.tasks[4]
            self.assertTrue(run.await_args.kwargs["confirm_writes"])
        self.assertIn("Updated 1", m.set_codex_default("write"))
        self.assertEqual(m.permission_mode(m._thread(4)), "write")

    @patch("nightwire.windows.NATIVE", False)
    async def test_windows_access_authorized_by_owner_and_scoped_to_turn(self):

        self.enable_general()
        self.manager.bind(4, "codex", self.projects)
        with patch("nightwire.windows.probe", return_value=True) as probe:
            self.i.user.id = 9
            await self.permissions(self.i, scope="codex-default", windows=True)
            probe.assert_not_called()
            self.i.user.id = 3
            await self.permissions(self.i, scope="codex-default", windows=True)
            self.assertTrue(self.manager.codex_windows(4))
            with patch("nightwire.interactive.run", return_value=(str(uuid4()), "ok")) as run:
                await self.manager.reply(4, "work", AsyncMock())
                await self.manager.tasks[4]
                self.assertTrue(run.await_args.kwargs["windows_access"])
            self.i.channel = self.thread
            await self.permissions(self.i, windows=False)
            self.assertFalse(self.manager.codex_windows(4))
            self.assertTrue(self.manager.codex_windows())

    @patch("nightwire.windows.probe", return_value=True)
    @patch("nightwire.windows.is_wsl", return_value=True)
    @patch("nightwire.windows.NATIVE", False)
    async def test_native_codex_host_default_and_opt_out(self, wsl, probe):

        self.enable_general()
        m = self.manager
        m.bind(4, "codex", self.projects)
        m.codex_network(True)
        await m.set_windows(None, True)
        self.i.channel = self.thread
        self.assertIn("FULL HOST", m.status(4))
        with patch("nightwire.interactive.run", return_value=(str(uuid4()), "ok")) as run:
            await m.reply(4, "work", AsyncMock())
            await m.tasks[4]
            self.assertTrue(run.await_args.kwargs["full_host"])
            self.assertNotIn("nightwire_windows", run.await_args.args[2])
            await self.permissions(self.i, full_host=False)
            self.assertNotIn("FULL HOST", m.status(4))
            await m.reply(4, "work", AsyncMock())
            await m.tasks[4]
            self.assertFalse(run.await_args.kwargs.get("full_host"))
            self.assertTrue(run.await_args.kwargs["windows_access"])
            await self.permissions(self.i, full_host=True)
            await self.permissions(self.i, scope="codex-default", full_host=False)
            self.assertFalse(m.full_host_default(4))
            await self.permissions(self.i, scope="codex-default", full_host=True)
            await m.set_windows(4, False)
            self.assertNotIn("FULL HOST", m.status(4))
            await m.reply(4, "work", AsyncMock())
            await m.tasks[4]
            self.assertFalse(run.await_args.kwargs.get("full_host"))
            self.assertFalse(run.await_args.kwargs.get("windows_access"))

    async def test_owner_can_enable_network_on_existing_writable_threads(self):

        self.enable_general()
        m = self.manager
        m.bind(4, "codex", self.projects)
        m.codex_network(False)
        self.i.user.id = 99
        await self.permissions(self.i, scope="codex-default", network=True)
        self.assertFalse(m.codex_network())
        self.i.user.id = 3
        await self.permissions(self.i, "write", "codex-default", network=True)
        self.assertIn("network on", m.status(4))
        with patch("nightwire.interactive.run", return_value=(str(uuid4()), "ok")) as run:
            await m.reply(4, "online", AsyncMock())
            await m.tasks[4]
            self.assertTrue(run.await_args.kwargs["network"])
            self.assertFalse(run.await_args.kwargs["confirm_writes"])
        await m.close()
        reopened = Manager(m.config, self.storage / "db")
        self.addAsyncCleanup(reopened.close)
        self.assertTrue(reopened.codex_network())
        reopened.codex_network(False)
        self.assertIn("network off", reopened.status(4))
        with patch("nightwire.interactive.run", return_value=(str(uuid4()), "ok")) as run:
            await reopened.reply(4, "offline", AsyncMock())
            with self.assertRaisesRegex(UserError, "queued"):
                reopened.codex_network(True)
            await reopened.tasks[4]
            self.assertFalse(run.await_args.kwargs.get("network"))

    async def test_koji_resume_inherits_default_and_keeps_explicit_read(self):
        from nightwire.history import SavedSession

        self.enable_general()
        m = self.manager
        m.set_codex_default("write")
        saved = SavedSession("ab" * 16, "koji", self.projects)
        with patch("nightwire.history.locate", return_value=saved):
            await self.resume(self.i, saved.id)
            self.assertEqual(m.permission_mode(m._thread(4)), "write")
            await self.resume(self.i, saved.id, write=False)
            await self.resume(self.i, saved.id)
            self.assertEqual(m.permission_mode(m._thread(4)), "read")

    @patch("nightwire.windows.NATIVE", False)
    async def test_koji_inherits_codex_permissions(self):
        self.enable_general()
        m = self.manager
        m.set_codex_default("write")
        m.codex_network(True)
        with patch("nightwire.windows.probe", return_value=True):
            await m.set_windows(None, True)
        ask = self.client.tree.get_command("ask", guild=self.client.guild_scope).callback
        with patch("nightwire.koji_runner.run", return_value=("ac" * 16, "ok")) as run:
            await ask(self.i, "edit", agent="koji", name="automatic")
            await m.tasks[4]
            options = run.await_args.kwargs
            self.assertTrue(
                options["writable"] and options["network"] and options["windows_access"]
            )
            self.assertFalse(options["confirm_writes"])
            self.assertNotIn("steering", options)
            self.assertNotIn("MCP", run.await_args.args[2])
            m.set_codex_default("ask")
            self.assertEqual(m.permission_mode(m._thread(4)), "ask")
            await m.set_windows(4, False)
            await m.reply(4, "again", AsyncMock())
            await m.tasks[4]
            self.assertTrue(run.await_args.kwargs["confirm_writes"])
            self.assertFalse(run.await_args.kwargs.get("windows_access"))
            m.permissions(4, "read")
            m.set_codex_default("write")
            await m.reply(4, "inspect", AsyncMock())
            await m.tasks[4]
            self.assertFalse(run.await_args.kwargs["writable"])
            self.assertFalse(run.await_args.kwargs.get("network"))

    async def test_ask_defaults_to_auto_write_but_supports_opt_out(self):
        self.enable_general()
        m = self.manager
        m.set_codex_default("write")
        m.codex_network(True)
        ask = self.client.tree.get_command("ask", guild=self.client.guild_scope).callback
        with patch("nightwire.interactive.run", return_value=(str(uuid4()), "ok")) as run:
            await ask(self.i, "edit", name="automatic")
            await m.tasks[4]
            self.assertTrue(run.await_args.kwargs["writable"])
            self.assertFalse(run.await_args.kwargs["confirm_writes"])
            self.assertFalse(run.await_args.kwargs["steering"].paused)
            m.permissions(4, "ask")
            await m.reply(4, "again", AsyncMock())
            await m.tasks[4]
            self.assertTrue(run.await_args.kwargs["confirm_writes"])
        self.thread.id = 5
        with patch("nightwire.interactive.run", return_value=(str(uuid4()), "ok")) as run:
            await ask(self.i, "inspect", name="read", write=False)
            await m.tasks[5]
            self.assertFalse(run.await_args.kwargs["writable"])
            self.assertFalse(run.await_args.kwargs.get("network"))

    async def test_existing_saved_thread_changes_mode_and_resumes_same_session(self):
        self.enable_general()
        sid = self.save("Legacy", cwd=self.projects)
        await self.resume(self.i, sid, write=False)
        self.assertEqual(self.manager._thread(4)["cwd"], str(self.projects))
        self.i.channel = self.thread
        await self.permissions(self.i)
        self.assertIn("Read-only", self.i.edit_original_response.await_args.kwargs["content"])
        self.manager.tune(4, model="demo", notify=True)
        await self.permissions(self.i, "write")
        self.assertIn(PROJECTS, self.i.edit_original_response.await_args.kwargs["content"])
        cfg = self.manager.config
        await self.manager.close()
        self.manager = Manager(cfg, self.storage / "db")
        self.addAsyncCleanup(self.manager.close)
        self.assertEqual(self.manager.linked_thread(sid), 4)
        self.assertEqual(self.manager.prefs(4)["model"], "demo")
        with patch("nightwire.interactive.run", return_value=(sid, "ok")) as run:
            await self.manager.reply(4, "edit", AsyncMock())
            await self.manager.tasks[4]
            self.assertEqual(run.await_args.args[1:4], (self.projects, "edit", sid))
            self.assertTrue(run.await_args.kwargs["writable"])
            self.assertIn("ask", run.await_args.kwargs)
        self.manager.permissions(4, "read")
        self.assertFalse(self.manager._thread(4)["writable"])
        self.assertEqual(self.manager._thread(4)["session"], sid)
        self.channel.create_thread.assert_awaited_once()

    async def test_resume_write_new_and_linked(self):
        self.enable_general()
        sid = self.save("Original", cwd=self.projects)
        await self.resume(self.i, sid, write=True)
        self.assertTrue(self.manager._thread(4)["writable"])
        await self.resume(self.i, sid, write=False)
        self.assertFalse(self.manager._thread(4)["writable"])
        await self.resume(self.i, sid)
        self.assertFalse(self.manager._thread(4)["writable"])
        await self.resume(self.i, sid, write=True)
        self.assertTrue(self.manager._thread(4)["writable"])
        self.channel.create_thread.assert_awaited_once()
        self.assertEqual(self.manager.linked_thread(sid), 4)

    async def test_resume_original_folder_with_default_writes(self):
        self.enable_general()
        sid = self.save("Other", cwd=self.other)
        await self.resume(self.i, sid)
        row = self.manager._thread(4)
        self.assertEqual(row["cwd"], str(self.other))
        self.assertTrue(row["writable"])
        self.assertEqual(self.manager.permission_mode(row), "write")

    async def test_permissions_owner_idle_and_schedule(self):
        self.enable_general()
        sid = self.save("Original", cwd=self.projects)
        await self.resume(self.i, sid, write=False)
        await self.permissions(self.i, "write")
        self.i.channel = self.thread
        self.i.user.id = 99
        await self.permissions(self.i, "write")
        self.assertFalse(self.manager._thread(4)["writable"])
        self.manager.schedule(4, "test", 999, 0, 1)
        with self.assertRaisesRegex(UserError, "unschedule"):
            self.manager.permissions(4, "write")
        self.manager.unschedule(4)
        await self.manager.reply(4, "pending", AsyncMock())
        with self.assertRaisesRegex(UserError, "pending"):
            self.manager.permissions(4, "write")
        await self.manager.stop(4)
        self.assertFalse(self.manager._thread(4)["writable"])

    async def test_named_read_override_survives_reopen(self):
        self.manager.config = Config(1, 2, 3, codex_steering=False)
        self.manager.bind(4, "codex", self.app, mode="read")
        self.manager.permissions(4, "read")
        cfg = self.manager.config
        await self.manager.close()
        self.manager = Manager(cfg, self.storage / "db")
        self.addAsyncCleanup(self.manager.close)
        self.assertFalse(self.manager._thread(4)["writable"])
        self.manager.permissions(4, "write")
        self.assertTrue(self.manager._thread(4)["writable"])
        self.manager.permissions(4, "read")
        await self.manager.terminate(4)
        self.assertFalse(self.manager.db.execute("SELECT * FROM read_only_threads").fetchall())
