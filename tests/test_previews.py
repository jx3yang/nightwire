import asyncio
import os
import re
import unittest
from pathlib import Path
from tempfile import TemporaryDirectory
from types import SimpleNamespace
from unittest.mock import AsyncMock, Mock, patch

import aiohttp
import discord

from nightwire.controls import Card
from nightwire.exports import open_original
from nightwire.previews import Previews
from nightwire.state import UserError


class PreviewTests(unittest.IsolatedAsyncioTestCase):
    async def asyncSetUp(self):
        self.root = Path(self.enterContext(TemporaryDirectory())).resolve()
        self.path = self.root / "a report.html"
        self.path.write_text('<link rel="stylesheet" href="assets/style.css">')
        self.thread = Mock(spec=discord.Thread, id=42)
        self.thread.guild.filesize_limit = 1024
        self.manager = Mock(config=SimpleNamespace(owner_id=123))
        self.manager._thread.return_value = {"cwd": str(self.root)}
        self.server = self.manager.previews = Previews(self.manager._thread)
        self.addAsyncCleanup(self.server.close)
        self.card = Card(self.thread, self.manager.config, self.manager)
        self.card.identity("codex", "solo", self.root)
        self.enterContext(patch("nightwire.discord_bot.valid_thread", return_value=True))
        self.client = await self.enterAsyncContext(aiohttp.ClientSession())

    async def link(self):
        await self.card.answer("[report](a%20report.html)")
        text, link = self.thread.send.await_args_list
        self.assertTrue(link.kwargs["silent"])
        self.assertTrue(link.kwargs["suppress_embeds"])
        return re.search(r"\[Quick preview\]\((http://127\.0\.0\.1:\d+/[\w-]+/)\)", link.args[0])[1]

    async def test_owner_opens_original_without_upload_or_preview(self):
        self.thread.permissions_for.return_value.attach_files = False
        with patch.object(self.server, "link", side_effect=OSError):
            await self.card.answer("[report](a%20report.html)")
        view = self.thread.send.await_args_list[1].kwargs["view"]
        (button,) = view.children
        self.assertEqual(button.label, "Open original")
        interaction = AsyncMock(
            channel=self.thread, channel_id=42, user=SimpleNamespace(id=124, bot=False)
        )
        with patch("nightwire.exports.open_original") as launch:
            await button.callback(interaction)
            launch.assert_not_called()
            interaction.user.id = 123
            await button.callback(interaction)
            launch.assert_called_once_with(self.path)
            self.path.write_text("changed")
            await button.callback(interaction)
            launch.assert_called_once()

    async def test_original_still_available_after_attachment(self):
        await self.link()
        view = self.thread.send.await_args.kwargs["view"]
        original, attach = view.children
        interaction = AsyncMock(
            channel=self.thread, channel_id=42, user=SimpleNamespace(id=123, bot=False)
        )
        await attach.callback(interaction)
        self.assertEqual(view.children, [original])
        self.manager._thread.side_effect = UserError("closed")
        with patch("nightwire.exports.open_original") as launch:
            await original.callback(interaction)
            launch.assert_not_called()

    def test_windows_desktop_receives_literal_path(self):
        path = self.root / "report $test [1] 'demo'.html"
        if os.name == "nt":
            path.write_text("report")
            with patch("os.startfile") as launch:
                open_original(path)
                launch.assert_called_once_with(path)
                with self.assertRaises(OSError):
                    open_original(self.root / "test.exe")
            return
        target = b"\\\\wsl.localhost\\Ubuntu\\report $test [1] 'demo'.html"
        with (
            patch("platform.release", return_value="microsoft-WSL2"),
            patch("subprocess.run") as run,
        ):
            run.return_value.stdout = target + b"\n"
            open_original(path)
            convert, launch = run.call_args_list
            self.assertEqual(convert.args[0][-1], str(path))
            self.assertEqual(launch.kwargs["input"], target)
            self.assertIn("-LiteralPath", launch.args[0][-1])
            self.assertNotIn("$test", launch.args[0][-1])
            with self.assertRaises(OSError):
                open_original(self.root / "test.exe")

    async def test_link_and_refresh(self):
        url = await self.link()
        self.assertIn("view", self.thread.send.await_args.kwargs)
        async with self.client.get(url) as response:
            self.assertEqual(response.content_type, "text/html")
            self.assertIn("sandbox", response.headers["Content-Security-Policy"])
            self.assertEqual(await response.text(), self.path.read_text())
        self.path.write_text("updated")
        async with self.client.get(url) as response:
            self.assertEqual(await response.text(), "updated")
        self.manager._thread.side_effect = UserError("closed")
        async with self.client.get(url) as response:
            self.assertEqual(response.status, 404)

    async def test_assets_and_scope(self):
        self.thread.permissions_for.return_value.attach_files = False
        url = await self.link()
        (self.root / "assets").mkdir()
        (self.root / "assets/style.css").write_text("body {}")
        (self.root / "other.html").write_text("private")
        (self.root / ".secret.js").write_text("private")
        if os.name == "nt":
            (self.root / "swap.js").hardlink_to(self.root / "other.html")
        else:
            (self.root / "swap.js").symlink_to("other.html")
        async with self.client.get(url + "assets/style.css") as response:
            self.assertEqual(await response.text(), "body {}")
        for suffix in ["other.html", ".secret.js", "swap.js", "assets/", "../", "/etc/file.js"]:
            async with self.client.get(url + suffix) as response:
                self.assertEqual(response.status, 404, suffix)
        if os.name == "nt":
            for asset in ["%5Cother.js", "C:out.js", "out:stream.js", "%5C%5Cwsl$%5Cexample%5Cout.js"]:
                async with self.client.get(url + asset) as response:
                    self.assertEqual(response.status, 404, asset)
        async with self.client.get(url, headers={"Host": "attacker.invalid"}) as response:
            self.assertEqual(response.status, 404)
        self.path.unlink()
        if os.name == "nt":
            self.path.hardlink_to(self.root / "other.html")
        else:
            self.path.symlink_to("other.html")
        async with self.client.get(url) as response:
            self.assertEqual(response.status, 404)

    async def test_local_media_and_seeking(self):
        url = await self.link()
        (self.root / "audio").mkdir()
        for name, kind in [("audio/clip.wav", "audio/"), ("movie.mp4", "video/")]:
            (self.root / name).write_bytes(b"0123456789")
            async with self.client.head(url + name) as response:
                self.assertEqual(response.status, 200)
                self.assertTrue(response.content_type.startswith(kind))
                self.assertEqual(response.content_length, 10)
                self.assertEqual(response.headers["Accept-Ranges"], "bytes")
                self.assertIn("media-src 'self'", response.headers["Content-Security-Policy"])
            for spec, interval, expected in [
                ("0-1", "0-1", b"01"),
                ("6-", "6-9", b"6789"),
                ("-3", "7-9", b"789"),
                ("8-20", "8-9", b"89"),
            ]:
                async with self.client.get(
                    url + name, headers={"Range": "bytes=" + spec}
                ) as response:
                    self.assertEqual(response.status, 206)
                    self.assertEqual(response.headers["Content-Range"], f"bytes {interval}/10")
                    self.assertEqual(await response.read(), expected)
            for spec in ["10-", "2-1", "-0", "broken"]:
                async with self.client.get(
                    url + name, headers={"Range": "bytes=" + spec}
                ) as response:
                    self.assertEqual(response.status, 416)
                    self.assertEqual(response.headers["Content-Range"], "bytes */10")

    async def test_concurrent_and_restart(self):
        links = await asyncio.gather(
            *(self.server.link(42, self.root, self.path) for _ in range(2))
        )
        self.assertEqual(len({url.split("/")[2] for url, _ in links}), 1)
        self.server.revoke(42)
        async with self.client.get(links[0][0]) as response:
            self.assertEqual(response.status, 404)
        await self.server.close()
        self.assertFalse(self.server.pages)
        self.assertIsNone(self.server.runner)

    async def test_listener_failure_keeps_attachment(self):
        with patch.object(self.server, "link", side_effect=OSError):
            await self.card.answer("[report](a%20report.html)")
        self.assertIn("view", self.thread.send.await_args_list[1].kwargs)
        self.assertIn("preview unavailable", self.thread.send.await_args.args[0])
