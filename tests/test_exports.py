import os
import unittest
from pathlib import Path
from tempfile import TemporaryDirectory
from types import SimpleNamespace
from unittest.mock import AsyncMock, Mock, patch

import discord

from nightwire.controls import Card
from nightwire.exports import linked_files, snapshot


class Exports(unittest.IsolatedAsyncioTestCase):
    def setUp(self):
        self.root = Path(self.enterContext(TemporaryDirectory())).resolve()
        self.enterContext(patch("nightwire.paths.projects", return_value=self.root / "Projects"))
        self.enterContext(patch.object(Path, "home", return_value=self.root))
        self.enterContext(patch("nightwire.discord_bot.valid_thread", return_value=True))
        self.thread = Mock(spec=discord.Thread, id=42)
        self.thread.guild.filesize_limit = 100
        self.manager = Mock(config=SimpleNamespace(owner_id=123))
        self.manager._thread.return_value = {"cwd": str(self.root)}
        self.card = Card(self.thread, self.manager.config, self.manager)
        self.card.identity("codex", "solo", self.root)
        self.files = []

        async def send(*args, **kwargs):
            for file in kwargs.get("files", []):
                self.assertFalse(kwargs["allowed_mentions"].everyone)
                self.files.append((file.filename, file.fp.read()))
            return Mock(spec=discord.Message)

        self.thread.send.side_effect = send

    @unittest.skipUnless(os.name == "nt", "Windows Explorer")
    async def test_folder_button(self):
        from nightwire.exports import folder_links

        folder = self.root / "Moving Wallpapers"
        folder.mkdir()
        link = f"[Open your animated wallpapers folder](<{folder.as_posix()}>)"
        sample = f"`{link}`"
        rendered, folders = folder_links(f"{link} {sample}", self.root)
        self.assertEqual(folders, (folder,))
        self.assertTrue(rendered.startswith("Open your animated wallpapers folder"))
        self.assertTrue(rendered.endswith(sample))
        self.assertEqual(folder_links(rendered, self.root), (rendered, folders))
        self.assertEqual(folder_links(f"[open]({folder.as_uri()})", self.root)[1], folders)
        self.assertEqual(folder_links("[web](https://example.com)", self.root)[1], ())
        self.assertEqual(folder_links(r"[remote](\\host\share)", self.root)[1], ())
        await self.card.answer(link)
        self.assertEqual(self.files, [])
        button = self.thread.send.call_args.kwargs["view"].children[0]
        self.assertEqual(button.label, "Open in Explorer")
        interaction = SimpleNamespace(
            channel=self.thread, channel_id=42, user=SimpleNamespace(id=999, bot=False),
            response=AsyncMock(), edit_original_response=AsyncMock(),
        )
        with patch("os.startfile") as launch:
            await button.callback(interaction)
            launch.assert_not_called()
            interaction.user.id = 123
            await button.callback(interaction)
            launch.assert_called_once_with(str(folder), "explore")
            folder.rmdir()
            folder.write_text("changed")
            await button.callback(interaction)
            self.assertEqual(launch.call_count, 1)

    @unittest.skipUnless(os.name == "nt", "Windows desktop")
    async def test_markdown_desktop_actions(self):
        path = self.root / "PrismStudy" / "README.md"
        path.parent.mkdir()
        path.write_bytes(b"# Overview")
        await self.card.answer("[Readme](PrismStudy/README.md)")
        view = self.thread.send.await_args.kwargs["view"]
        buttons = {b.label: b for b in view.children}
        self.assertEqual(set(buttons), {"Open original", "Show in Explorer", "Attach file"})
        interaction = SimpleNamespace(
            channel=self.thread, channel_id=42, user=SimpleNamespace(id=999, bot=False),
            response=AsyncMock(), edit_original_response=AsyncMock(),
        )
        with patch("os.startfile") as launch, patch("nightwire.exports.reveal_file") as reveal:
            await buttons["Open original"].callback(interaction)
            launch.assert_not_called()
            interaction.user.id = 123
            await buttons["Open original"].callback(interaction)
            launch.assert_called_once_with(path)
            await buttons["Show in Explorer"].callback(interaction)
            reveal.assert_called_once_with(self.root, path)
            path.write_bytes(b"changed")
            await buttons["Open original"].callback(interaction)
            self.assertEqual(launch.call_count, 1)
        self.assertEqual(self.files, [])

    @unittest.skipUnless(os.name == "nt", "Windows desktop")
    async def test_markdown_without_association(self):
        from nightwire.exports import open_original

        path = self.root / "project notes.md"
        path.write_bytes(b"notes")
        with (
            patch("os.startfile", side_effect=OSError(0, "No association", str(path), 1155)),
            patch("subprocess.Popen") as launch,
        ):
            open_original(path)
            command, filename = launch.call_args.args[0]
            self.assertEqual(Path(command).name, "notepad.exe")
            self.assertEqual(filename, str(path))

    async def test_output_citation_and_resend(self):
        from nightwire.exports import output_citations

        pdf = self.root / "output files" / "EE-Project-Guide.pdf"
        pdf.parent.mkdir()
        pdf.write_bytes(b"%PDF-1.7")
        raw = f':codex-file-citation{{path="{pdf.as_posix()}" purpose="output"}}'
        rendered, paths = output_citations(raw, self.root)
        self.assertNotIn("codex-file-citation", rendered)
        self.assertIn(pdf.name, rendered)
        self.assertEqual(paths, (pdf,))
        self.assertEqual(output_citations(rendered, self.root), (rendered, paths))
        for example in (f"`{raw}`", f"```\n{raw}\n```", raw.replace("output\"", "input\"")):
            self.assertEqual(output_citations(example, self.root), (example, ()))
        self.card.started_ns = 0
        await self.card.answer(raw + " " + raw)
        self.assertEqual(self.files, [(pdf.name, b"%PDF-1.7")])
        if os.name == "nt":
            view = self.thread.send.call_args.kwargs["view"]
            self.assertEqual(view.children[0].label, "Show in Explorer")
            interaction = AsyncMock(channel=self.thread, channel_id=42,
                                    user=SimpleNamespace(id=123, bot=False))
            with patch("nightwire.exports.subprocess.run") as run:
                await view.children[0].callback(interaction)
                self.assertEqual(run.call_args.args[0][-1], str(pdf))
        self.card.offered.clear()
        self.card.started_ns = pdf.stat().st_mtime_ns + 1
        self.thread.send.reset_mock()
        await self.card.answer(rendered)
        views = [c.kwargs["view"] for c in self.thread.send.call_args_list if "view" in c.kwargs]
        self.assertTrue(any(b.label == "Attach file" for v in views if v for b in v.children))

    async def test_final_answer_only(self):
        await self.card.start("Working")
        self.card.started_ns = 0
        clip = self.root / "audio mix.wav"
        clip.write_bytes(b"sound")
        (self.root / "plot.png").write_bytes(b"image")
        answer = f"[play]({clip.as_uri()}) [again](audio%20mix.wav) ![plot](sandbox:{self.root}/plot.png)"
        await self.card.commentary(answer)
        await self.card(answer)
        self.assertEqual(self.files, [])
        await self.card.finish(answer)
        self.assertEqual(self.files, [("audio mix.wav", b"sound"), ("plot.png", b"image")])

    def test_scope(self):
        answer = """[link](https://example.org/file.png) [up](%2e%2e/song.wav)
[secret](.private/key.txt) [outside](/etc/file.pdf) [script](source.py)
`[example](example.png)`
```
[demo](demo.png)
```
[download](<exports/my report (1).pdf>)"""
        self.assertEqual(
            list(linked_files(answer, self.root)), [self.root / "exports/my report (1).pdf"]
        )

    async def test_projects_includes_hidden_files_and_siblings(self):
        projects = self.root / "Projects"
        cwd = projects / "current"
        cwd.mkdir(parents=True)
        folder = projects / "other/.outputs/.nested"
        folder.mkdir(parents=True)
        clip = folder / ".take.wav"
        clip.write_bytes(b"sound")
        self.card.identity("codex", "solo", cwd)
        self.manager._thread.return_value = {"cwd": str(cwd)}
        await self.card.answer(
            f"[listen](../other/.outputs/.nested/.take.wav) [same]({clip}) "
            "[again](~/Projects/other/.outputs/.nested/.take.wav)"
        )
        self.assertEqual(self.files, [(".take.wav", b"sound")])
        for name in ["export.bin", "no_extension", ".env", "source.py"]:
            path = folder / name
            path.write_bytes(b"test")
            await self.card.answer(f"[download]({path})")
            self.assertIn("view", self.thread.send.await_args.kwargs)
            buttons = self.thread.send.await_args.kwargs["view"].children
            button = next(b for b in buttons if b.label == "Attach file")
            await button.callback(
                AsyncMock(
                    channel=self.thread, channel_id=42, user=SimpleNamespace(id=123, bot=False)
                )
            )
            self.assertEqual(self.files[-1], (name, b"test"))

    async def test_quoted_titles_and_code_examples(self):
        for name in ("draft.png", "plot.png", "my clip (1).wav"):
            (self.root / name).write_bytes(b"media")
        answer = """````markdown
```
[example](draft.png)
```
````
~~~~
~~~example
[example](draft.png)
~~~~~
    [example](draft.png)
Example: ``[example](draft.png)`` and `[example](draft.png)`.
Multiline ``answer with `ticks`
[example](draft.png)``
![Chart](plot.png "Figure (1)") [`Listen`](<my clip (1).wav> 'Audio')
"""
        await self.card.answer(answer)
        self.assertEqual(self.files, [("plot.png", b"media"), ("my clip (1).wav", b"media")])

    def test_link_examples_do_not_create_new_targets(self):
        answer = r"""[example]`hidden`(draft.png) [example](dra`hidden`ft.png)
\[example](draft.png) [source](main.py:42:1)
[example](https://example.org/draft.png "Remote")
[escape](../../outside.png "Outside")
````markdown
```
[unclosed](draft.png)"""
        self.assertEqual(list(linked_files(answer, self.root / "Projects/current")), [])

    def test_projects_boundary(self):
        cwd = self.root / "Projects/current"
        answer = """[escape](../../outside.wav) [absolute](/etc/passwd)
[similar](~/Projects2/clip.wav) [encoded](%2e%2e/%2e%2e/secret.wav)"""
        self.assertEqual(list(linked_files(answer, cwd)), [])
        with self.assertRaises(OSError):
            snapshot(cwd, self.root / "outside.wav", 100)

    def test_unsafe(self):
        (self.root / "file.wav").write_bytes(b"sound")
        names = ["copy.wav", "missing.wav"]
        if os.name == "nt":
            names += ["file.wav:stream.wav", "CON.wav"]
        else:
            (self.root / "link.wav").symlink_to("file.wav")
            (self.root / "dir").symlink_to(self.root)
            os.mkfifo(self.root / "fifo.wav")
            names += ["link.wav", "dir/file.wav", "fifo.wav"]
        (self.root / "copy.wav").hardlink_to(self.root / "file.wav")
        for name in names:
            with self.subTest(name=name), self.assertRaises(OSError):
                snapshot(self.root, Path(name), 100)

    @unittest.skipUnless(os.name == "nt", "native Windows filesystem")
    def test_windows_paths_and_junction_swap(self):
        import _winapi

        folder = self.root / "exports"
        folder.mkdir()
        path = folder / "\u00e9 clip.wav"
        path.write_bytes(b"media")
        answer = f"[file]({path.as_uri()}) [duplicate]({str(path).upper()})"
        self.assertEqual(list(linked_files(answer, self.root)), [path])
        self.assertEqual(snapshot(self.root, path, 10)[1], b"media")
        unc = Path(r"\\host\share\project")
        self.assertEqual(
            list(linked_files("[ok](file://host/share/project/x.wav) [no](//other/share/x.wav)", unc)),
            [unc / "x.wav"],
        )
        for host in ("wsl$", "WSL.localhost"):
            linux = Path(rf"\\{host}\example\project")
            self.assertEqual(list(linked_files("[audio](x.wav)", linux)), [])
        old = self.root / "old"
        folder.rename(old)
        _winapi.CreateJunction(str(old), str(folder))
        with self.assertRaises(OSError):
            snapshot(self.root, path, 10)

    async def test_existing_media_grouped_in_link_order(self):
        names = ["take.wav", "demo.MP3", "clip.mp4", "cover.jpg"] + [f"{i}.ogg" for i in range(8)]
        for name in names:
            path = self.root / name
            path.write_bytes(b"media")
            os.utime(path, (1, 1))
        await self.card.answer(" ".join(f"[play]({name})" for name in names))
        calls = self.thread.send.await_args_list
        self.assertEqual(len(calls), 3)
        self.assertEqual([len(c.kwargs["files"]) for c in calls[1:]], [10, 2])
        self.assertEqual([name for name, _ in self.files], names)

    async def test_split_by_total_size_and_skip_oversized(self):
        for name, size in [("a.wav", 6), ("big.wav", 101), ("b.wav", 4), ("c.wav", 1)]:
            (self.root / name).write_bytes(b"x" * size)
        with patch("nightwire.exports._BATCH_BYTES", 10):
            await self.card.answer("[a](a.wav) [big](big.wav) [b](b.wav) [c](c.wav)")
        self.assertEqual(
            [
                len(c.kwargs["files"])
                for c in self.thread.send.await_args_list
                if "files" in c.kwargs
            ],
            [2, 1],
        )
        self.assertIn("upload limit", self.thread.send.await_args.args[0])

    async def test_existing_file(self):
        for name in ["old.pdf", "changed.pdf"]:
            path = self.root / name
            path.write_bytes(b"sound")
            os.utime(path, (1, 1))
            await self.card.answer(f"[clip]({name})")
            buttons = self.thread.send.await_args.kwargs["view"].children
            button = next(b for b in buttons if b.label == "Attach file")
            i = AsyncMock(
                channel=self.thread, channel_id=42, user=SimpleNamespace(id=124, bot=False)
            )
            await button.callback(i)
            i.response.defer.assert_not_awaited()
            i.user.id = 123
            if name == "changed.pdf":
                path.write_bytes(b"changed")
            await button.callback(i)
            i.response.defer.assert_awaited_once()
        self.assertEqual(self.files, [("old.pdf", b"sound")])

    async def test_fallback(self):
        (self.root / "big.mp4").write_bytes(b"x" * 101)
        await self.card.answer("[movie](big.mp4)")
        self.assertIn("upload limit", self.thread.send.await_args.args[0])
        self.thread.permissions_for.return_value.attach_files = False
        await self.card.answer("[movie](other.mp4)")
        self.assertIn("Attach Files", self.thread.send.await_args.args[0])
        self.assertEqual(self.files, [])

    async def test_failed_upload_keeps_answer(self):
        (self.root / "demo.pdf").write_bytes(b"pdf")
        self.card.started_ns = 0
        with patch("nightwire.exports.upload", side_effect=TimeoutError):
            await self.card.answer("[report](demo.pdf)")
        self.assertIn("demo.pdf", self.thread.send.await_args_list[0].args[0])
        self.assertEqual(self.thread.send.await_count, 2)
