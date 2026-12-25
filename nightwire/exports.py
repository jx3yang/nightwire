"""Deliver linked workspace artifacts from completed agent answers."""

import asyncio
import io
import os
import platform
import re
import stat
import subprocess
import sys
import time
from contextlib import ExitStack, contextmanager
from pathlib import Path
from urllib.parse import unquote

import aiohttp
import discord

from . import paths
from .state import UserError

if os.name == "nt":
    from . import winfiles

_MEDIA = set("mp3 wav ogg opus m4a aac flac mp4 mov webm mkv png jpg jpeg gif webp avif".split())
_DOCUMENTS = set("pdf docx xlsx pptx csv".split())
_HTML = {"html", "htm"}
_EXTENSIONS = _MEDIA | _DOCUMENTS | _HTML | {"txt", "md", "zip"}
# Leave room for multipart headers in Discord's 25 MiB message request.
_BATCH_BYTES = 25 * 1024**2 - 64 * 1024
_FENCE = re.compile(r"`{3,}|~{3,}")
_INLINE_CODE = re.compile(r"(?<!`)(`++).*?(?<!`)\1(?!`)", re.S)
_LINK = re.compile(
    r"(?<!\\)\[[^\[\]\n]*\]\((<[^>\n]+>|(?:[^()\n]|\([^()\n]*\))+?)"
    r"""(?:(?<![ \t])[ \t]+(?:"[^"\n]*"|'[^'\n]*'))?\)"""
)


def permitted(path, root):
    if not path.name or ".." in path.parts:
        return False
    if os.name == "nt" and not winfiles.supported_path(path):
        return False
    if path.is_relative_to(paths.projects()):
        return True
    # Keep the original export policy for workspaces outside the projects folder.
    return (
        path.is_relative_to(root)
        and path.suffix[1:].lower() in _EXTENSIONS
        and not any(part.startswith(".") for part in path.relative_to(root).parts)
    )


def _paragraphs(answer):
    """Preserve separators and code samples when rewriting prose links."""
    fence = None
    paragraph = []
    for line in answer.splitlines(keepends=True):
        stripped = line.strip()
        if fence:
            if stripped.startswith(fence) and not stripped.strip(fence[0]):
                fence = None
        elif marker := _FENCE.match(stripped):
            fence = marker[0]
        elif stripped and not line.startswith(("    ", "\t")):
            paragraph.append(line)
            continue
        if paragraph:
            yield True, "".join(paragraph)
            paragraph.clear()
        yield False, line
    if paragraph:
        yield True, "".join(paragraph)


def _prose(answer):
    for prose, text in _paragraphs(answer):
        if prose:
            yield _INLINE_CODE.sub("\0", text)


_OUTPUT = re.compile(
    _INLINE_CODE.pattern
    + r'|(?<!\\):codex-file-citation\{\s*path="([^"`\n]+)"\s+purpose="output"\s*\}'
    + r'|📄 `([^`\n]+)`',
    re.S,
)


def output_citations(answer, root):
    """Preserve the path in Discord history so /resend can rebuild the controls."""
    files = {}

    def render(match):
        if match[1]:
            return match[0]
        target = match[2] or match[3]
        path = Path(target)
        if not target.isprintable() or not path.is_absolute() or not permitted(path, root):
            return match[0]
        if os.name == "nt" and (not re.fullmatch("[a-zA-Z]:", path.drive)
                                or ":" in target[2:]):
            return match[0]
        files[path] = None
        return f"📄 `{path}`"

    rendered = "".join(
        _OUTPUT.sub(render, text) if prose else text for prose, text in _paragraphs(answer)
    )
    return rendered, tuple(files)


def linked_files(answer, root):
    seen = set()
    for prose in _prose(answer):
        for match in _LINK.finditer(prose):
            target = match[1].removeprefix("<").removesuffix(">")
            if target.startswith("file:///"):
                target = target[7:]
            elif os.name == "nt" and target.startswith("file://"):
                target = target[5:]
            elif target.startswith("sandbox:/") or (
                os.name == "nt" and re.match(r"sandbox:[a-zA-Z]:[/\\]", target)
            ):
                target = target[8:]
            target = unquote(target.split("#")[0])
            if os.name == "nt":
                target = re.sub(r"^/(?=[a-zA-Z]:[/\\])", "", target)
                drive, rest = os.path.splitdrive(target)
                if ":" in rest or (drive and not Path(target).is_absolute()):
                    continue
            elif ":" in target or target.startswith("//"):
                continue
            if not target.isprintable():
                continue
            if target.startswith("~/"):
                target = str(Path.home() / target[2:])
            if not target or target.endswith("/"):
                continue
            path = Path(os.path.normpath(root / target))
            if path in seen or not permitted(path, root):
                continue
            seen.add(path)
            yield path


@contextmanager
def regular_file(path):
    if not path.is_absolute() or ".." in path.parts:
        raise OSError
    if os.name == "nt":
        from .private import open_read

        with open_read(path, private=False) as stream:
            yield stream, os.fstat(stream.fileno())
        return
    # Pin each directory so a concurrent symlink swap cannot redirect the read.
    flags = os.O_RDONLY | os.O_NOFOLLOW
    directory = os.open("/", flags | os.O_DIRECTORY)
    try:
        for part in path.parts[1:-1]:
            child = os.open(part, flags | os.O_DIRECTORY, dir_fd=directory)
            os.close(directory)
            directory = child
        fd = os.open(path.name, flags | os.O_NONBLOCK, dir_fd=directory)
    finally:
        os.close(directory)
    with os.fdopen(fd, "rb") as stream:
        info = os.fstat(fd)
        if not stat.S_ISREG(info.st_mode) or info.st_nlink != 1:
            raise OSError
        yield stream, info


def _version(stream, info):
    # Windows st_ctime is the creation time, unchanged by edits.
    change = winfiles.changed(stream) if os.name == "nt" else info.st_ctime_ns
    return info.st_dev, info.st_ino, change, info.st_mtime_ns, info.st_size


def snapshot(root, path, limit, *, since=None, expected=None):
    path = root / path
    if not root.is_absolute() or not permitted(path, root):
        raise OSError
    with regular_file(path) as (stream, info):
        if limit is not None and info.st_size > limit:
            raise OverflowError
        if not info.st_size:
            raise OSError
        version = _version(stream, info)
        latest = time.time_ns() if os.name == "nt" else info.st_ctime_ns
        if expected is not None and version != expected:
            raise OSError
        if limit is None or (
            since is not None
            and path.suffix[1:].lower() not in _MEDIA
            and (
                not since <= info.st_mtime_ns <= latest
                or path.suffix[1:].lower() not in _DOCUMENTS
            )
        ):
            return version, None
        data = stream.read(info.st_size)
        if len(data) != info.st_size or _version(stream, os.fstat(stream.fileno())) != version:
            raise OSError
        return version, data


def can_open_original(path):
    extension = path.suffix[1:].lower()
    return extension in _HTML or (
        os.name == "nt" and extension in _DOCUMENTS | _MEDIA | {"md", "markdown", "txt"}
    )


def open_original(path):
    """Open a document with its desktop application, never run arbitrary linked files."""
    if not can_open_original(path) or not path.is_absolute():
        raise OSError
    if os.name == "nt":
        with regular_file(path):
            try:
                os.startfile(path)
            except OSError as exc:
                if exc.winerror != 1155 or path.suffix.lower() not in {".md", ".markdown", ".txt"}:
                    raise
                notepad = Path(os.environ["SystemRoot"]) / "System32" / "notepad.exe"
                subprocess.Popen([str(notepad), str(path)])
        return
    options = dict(check=True, timeout=15, stderr=subprocess.DEVNULL)
    if "microsoft" in platform.release().lower():
        from .windows import POWERSHELL

        if any(c in str(path) for c in '\\:*?"<>|'):
            raise OSError
        target = subprocess.run(
            ["/usr/bin/wslpath", "-w", str(path)], stdout=subprocess.PIPE, **options
        ).stdout.rstrip(b"\r\n")
        if not target:
            raise OSError
        subprocess.run(
            [
                str(POWERSHELL),
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                "$ErrorActionPreference = 'Stop'; "
                "[Console]::InputEncoding = [Text.UTF8Encoding]::new($false); "
                "Invoke-Item -LiteralPath ([Console]::In.ReadToEnd())",
            ],
            input=target,
            stdout=subprocess.DEVNULL,
            **options,
        )
    else:
        command = "/usr/bin/open" if sys.platform == "darwin" else "/usr/bin/xdg-open"
        subprocess.run([command, path.as_uri()], stdout=subprocess.DEVNULL, **options)


class DesktopAction(discord.ui.View):
    def __init__(self, manager, tid, root, path):
        super().__init__(timeout=3600)
        self.manager, self.tid = manager, tid
        self.root, self.path = root, path

    async def authorize(self, interaction):
        from .discord_bot import valid_thread

        config = self.manager.config
        thread = interaction.channel
        if (
            interaction.user.bot
            or interaction.user.id != config.owner_id
            or interaction.channel_id != self.tid
            or not valid_thread(thread, config)
        ):
            await interaction.response.send_message("This action is unavailable.", ephemeral=True)
            return False
        await interaction.response.defer(ephemeral=True, thinking=True)
        return True

    def check_thread(self, thread):
        from .discord_bot import valid_thread

        if not valid_thread(thread, self.manager.config) or (
            Path(self.manager._thread(self.tid)["cwd"]) != self.root
        ):
            raise UserError("Thread changed.")


def explorer_target(path):
    # Keep Explorer local. Never dispatch an arbitrary file or shell URI.
    if not re.fullmatch(r"[a-zA-Z]:", path.drive) or not path.is_absolute():
        return False
    if not any(path.is_relative_to(base) for base in (paths.projects(), Path.home())):
        return False
    try:
        for item in [*reversed(path.parents), path]:
            if ":" in item.name or item.lstat().st_file_attributes & stat.FILE_ATTRIBUTE_REPARSE_POINT:
                return False
        return path.is_dir()
    except (OSError, ValueError):
        return False


def open_folder(path):
    if not explorer_target(path):
        raise OSError
    os.startfile(str(path), "explore")


def reveal_file(root, path):
    if not explorer_target(path.parent):
        raise OSError
    snapshot(root, path, None)
    explorer = Path(os.environ["SystemRoot"]) / "explorer.exe"
    subprocess.run([str(explorer), "/select,", str(path)], timeout=10, check=True)


class Reveal(DesktopAction):
    @discord.ui.button(label="Show in Explorer", style=discord.ButtonStyle.primary)
    async def reveal(self, interaction, button):
        if not await self.authorize(interaction):
            return
        try:
            self.check_thread(interaction.channel)
            await asyncio.to_thread(reveal_file, self.root, self.path)
            result = "Asked Windows Explorer to select the file on the PC running Nightwire."
        except (OSError, UserError, subprocess.SubprocessError):
            result = "Could not locate the file. Check the path and try /resend."
        await interaction.edit_original_response(content=result)


class Explore(DesktopAction):
    @discord.ui.button(label="Open in Explorer", style=discord.ButtonStyle.primary)
    async def explore(self, interaction, button):
        if not await self.authorize(interaction):
            return
        try:
            self.check_thread(interaction.channel)
            await asyncio.to_thread(open_folder, self.path)
            result = "Sent the folder to Explorer on the Windows PC running Nightwire."
        except (OSError, UserError):
            result = "Folder unavailable. Check the path and try /resend."
        await interaction.edit_original_response(content=result)


_FOLDER = re.compile(r"📁 `([a-zA-Z]:[^`\n]*?)`")


def folder_links(answer, root):
    """Keep paths readable and recoverable from Discord history for /resend."""
    folders = {}
    targets = {}
    for prose in _prose(answer):
        for m in _LINK.finditer(prose):
            target = unquote(m[1].removeprefix("<").removesuffix(">"))
            target = re.sub(r"^(?:file:///|sandbox:/?)(?=[a-zA-Z]:)", "", target)
            if not target or "`" in target or not target.isprintable():
                continue
            if target.startswith("~/"):
                target = str(Path.home() / target[2:])
            if ":" in target[2:] or target.startswith(("/", "\\")):
                continue
            path = Path(os.path.normpath(root / target))
            if explorer_target(path):
                targets[m[0]] = path
    # Skip inline and fenced examples, even if the same link also occurs in prose.
    def render(match):
        token = match[0]
        if token in targets:
            path = targets[token]
            folders[path] = None
            label = token[1:token.index("]")]
            return f"{label} · 📁 `{path}`"
        if found := _FOLDER.fullmatch(token):
            path = Path(found[1])
            if explorer_target(path):
                folders[path] = None
        return token

    return _FOLDER_TOKENS.sub(render, answer), tuple(folders)


_FOLDER_TOKENS = re.compile(
    r"^(?: {4}|\t).*?$|(?P<fence>`{3,}|~{3,}).*?(?P=fence)|`[^`]*`|"
    + _FOLDER.pattern + "|" + _LINK.pattern, re.M | re.S,
)


class Attach(Reveal):
    def __init__(self, manager, tid, root, path, version, *, can_attach=True):
        super().__init__(manager, tid, root, path)
        self.version = version
        self.remove_item(self.reveal)
        if os.name == "nt" and path.suffix[1:].lower() not in _HTML:
            self.add_item(self.reveal)
        if not can_open_original(path):
            self.remove_item(self.original)
        if not can_attach:
            self.remove_item(self.attach)

    @discord.ui.button(label="Open original", style=discord.ButtonStyle.primary)
    async def original(self, interaction, button):
        if not await self.authorize(interaction):
            return
        try:
            await asyncio.to_thread(snapshot, self.root, self.path, None, expected=self.version)
            self.check_thread(interaction.channel)
            await asyncio.to_thread(open_original, self.path)
            result = "Sent the original file to the desktop running Nightwire."
        except (OSError, OverflowError, UserError, subprocess.SubprocessError):
            result = "Could not open the original. Check the desktop connection or use /resend if the file changed."
        await interaction.edit_original_response(content=result)

    @discord.ui.button(label="Attach file", style=discord.ButtonStyle.primary)
    async def attach(self, interaction, button):
        if not await self.authorize(interaction):
            return
        thread = interaction.channel
        try:
            _, data = await asyncio.to_thread(
                snapshot, self.root, self.path, thread.guild.filesize_limit, expected=self.version
            )
            self.check_thread(thread)
            await upload(thread, [(self.path, data)])
        except (OSError, OverflowError, UserError, discord.HTTPException, aiohttp.ClientError):
            await interaction.edit_original_response(
                content="File changed or unavailable. Ask for a fresh link."
            )
            return
        await interaction.edit_original_response(content="File attached in this thread.")
        self.remove_item(button)
        if not self.children:
            self.stop()
        await interaction.message.edit(view=self if self.children else None)


async def upload(thread, batch):
    with ExitStack() as stack:
        files = [
            discord.File(stack.enter_context(io.BytesIO(data)), filename=path.name)
            for path, data in batch
        ]
        await thread.send(files=files, allowed_mentions=discord.AllowedMentions.none(), silent=True)


async def deliver_files(card, answer, citations=()):
    thread = card.thread
    batch = []
    notices = set()
    revealed = set()

    async def flush():
        if not batch:
            return
        card._guard()
        if Path(card.manager._thread(thread.id)["cwd"]) != card.root:
            raise UserError("Thread changed.")
        try:
            await upload(thread, batch)
        except (discord.HTTPException, aiohttp.ClientError, OSError):
            notices.add("Discord couldn't upload some files. Try /resend.")
        batch.clear()

    for path in [*card.generated, *citations, *linked_files(answer, card.root)]:
        if path in card.offered:
            continue
        card.offered.add(path)
        card._guard()
        can_attach = thread.permissions_for(thread.guild.me).attach_files
        html = path.suffix[1:].lower() in _HTML
        if not can_attach and not html:
            notices.add("Enable Attach Files for Nightwire to receive linked files.")
            if os.name != "nt":
                continue
        try:
            preview = None
            limit = thread.guild.filesize_limit
            if html:
                try:
                    url, size = await card.manager.previews.link(thread.id, card.root, path)
                    preview = f"[Quick preview]({url})"
                    can_attach = can_attach and size <= limit
                except OSError:
                    notices.add("Local preview unavailable. Try Open original.")
            version, data = await asyncio.to_thread(
                snapshot,
                path.parent if path in card.generated else card.root,
                path,
                None if html or not can_attach else limit,
                since=card.started_ns,
            )
            card._guard()
            if Path(card.manager._thread(thread.id)["cwd"]) != card.root:
                return
            if data is None:
                label = discord.utils.escape_markdown(
                    str(path.relative_to(card.root) if path.is_relative_to(card.root) else path)
                )
                if preview:
                    label = f"{preview} · {label}"
                elif not html and os.name == "nt":
                    revealed.add(path)
                    label = f"{label} · available for 1 hour"
                elif not html:
                    label = f"Attach to this thread? · {label} · available for 1 hour"
                await thread.send(
                    label,
                    silent=True,
                    suppress_embeds=True,
                    view=Attach(
                        card.manager, thread.id, card.root, path, version, can_attach=can_attach
                    ),
                    allowed_mentions=discord.AllowedMentions.none(),
                )
            else:
                if sum(len(content) for _, content in batch) + len(data) > _BATCH_BYTES:
                    await flush()
                batch.append((path, data))
                if len(batch) == 10:
                    await flush()
        except OverflowError:
            notices.add(
                "A linked file exceeds this server's upload limit. Ask for a smaller export."
            )
        except (OSError, ValueError):
            notices.add("A linked file was unavailable. Ask for a regular file in this workspace.")
        except (discord.HTTPException, aiohttp.ClientError):
            notices.add("Discord couldn't offer a linked file. The original link is above.")
    await flush()
    if os.name == "nt":
        for path in citations:
            if path in revealed:
                continue
            card._guard()
            await thread.send(
                f"📄 `{path.name}`", silent=True,
                view=Reveal(card.manager, thread.id, card.root, path),
                allowed_mentions=discord.AllowedMentions.none(),
            )
    if notices:
        await card("\n".join(sorted(notices)))
