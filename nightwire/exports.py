"""Deliver linked workspace artifacts from completed agent answers."""

import asyncio
import io
import os
import re
import stat
from contextlib import ExitStack, contextmanager
from pathlib import Path
from urllib.parse import unquote

import aiohttp
import discord

from .state import UserError

_MEDIA = set("mp3 wav ogg opus m4a aac flac mp4 mov webm mkv png jpg jpeg gif webp avif".split())
_DOCUMENTS = set("pdf docx xlsx pptx csv".split())
_HTML = {"html", "htm"}
_EXTENSIONS = _MEDIA | _DOCUMENTS | _HTML | {"txt", "md", "zip"}
# Leave room for multipart headers in Discord's 25 MiB message request.
_BATCH_BYTES = 25 * 1024**2 - 64 * 1024
_LINK = re.compile(r"\[[^\[\]\n]*\]\((<[^>\n]+>|(?:[^()\n]|\([^()\n]*\))+)\)")


def permitted(path, root):
    if not path.name or ".." in path.parts:
        return False
    if path.is_relative_to(Path.home() / "Projects"):
        return True
    # Keep the original export policy for workspaces outside ~/Projects.
    return (
        path.is_relative_to(root)
        and path.suffix[1:].lower() in _EXTENSIONS
        and not any(part.startswith(".") for part in path.relative_to(root).parts)
    )


def linked_files(answer, root):
    seen = set()
    fence = None
    for line in answer.splitlines():
        line = line.lstrip()
        if line.startswith(("```", "~~~")):
            if fence is None:
                fence = line[:3]
            elif line.startswith(fence):
                fence = None
            continue
        if fence:
            continue
        for match in _LINK.finditer(re.sub(r"`[^`]*`", "", line)):
            target = match[1].removeprefix("<").removesuffix(">")
            if target.startswith("file:///"):
                target = target[7:]
            elif target.startswith("sandbox:/"):
                target = target[8:]
            target = unquote(target.split("#")[0])
            if ":" in target or target.startswith("//") or not target.isprintable():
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


def snapshot(root, path, limit, *, since=None, expected=None):
    path = root / path
    if not root.is_absolute() or not permitted(path, root):
        raise OSError
    with regular_file(path) as (stream, info):
        if info.st_size > limit:
            raise OverflowError
        if not info.st_size:
            raise OSError
        version = (info.st_dev, info.st_ino, info.st_ctime_ns)
        if expected is not None and version != expected:
            raise OSError
        if (
            since is not None
            and path.suffix[1:].lower() not in _MEDIA
            and (
                not since <= info.st_mtime_ns <= info.st_ctime_ns
                or path.suffix[1:].lower() not in _DOCUMENTS
            )
        ):
            return version, None
        data = stream.read(info.st_size)
        if len(data) != info.st_size or os.fstat(stream.fileno()).st_ctime_ns != info.st_ctime_ns:
            raise OSError
        return version, data


class Attach(discord.ui.View):
    def __init__(self, manager, tid, root, path, version):
        super().__init__(timeout=3600)
        self.manager, self.tid = manager, tid
        self.root, self.path, self.version = root, path, version

    @discord.ui.button(label="Attach file", style=discord.ButtonStyle.primary)
    async def attach(self, interaction, button):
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
            return
        await interaction.response.defer(ephemeral=True, thinking=True)
        try:
            _, data = await asyncio.to_thread(
                snapshot, self.root, self.path, thread.guild.filesize_limit, expected=self.version
            )
            if not valid_thread(thread, config) or self.manager._thread(self.tid)["cwd"] != str(
                self.root
            ):
                raise UserError("Thread changed.")
            await upload(thread, [(self.path, data)])
        except (OSError, OverflowError, UserError, discord.HTTPException, aiohttp.ClientError):
            await interaction.edit_original_response(
                content="File changed or unavailable. Ask for a fresh link."
            )
            return
        await interaction.edit_original_response(content="File attached in this thread.")
        self.stop()
        await interaction.message.edit(view=None)


async def upload(thread, batch):
    with ExitStack() as stack:
        files = [
            discord.File(stack.enter_context(io.BytesIO(data)), filename=path.name)
            for path, data in batch
        ]
        await thread.send(files=files, allowed_mentions=discord.AllowedMentions.none(), silent=True)


async def deliver_files(card, answer):
    thread = card.thread
    batch = []
    notices = set()

    async def flush():
        if not batch:
            return
        card._guard()
        if card.manager._thread(thread.id)["cwd"] != str(card.root):
            raise UserError("Thread changed.")
        try:
            await upload(thread, batch)
        except (discord.HTTPException, aiohttp.ClientError, OSError):
            notices.add("Discord couldn't upload some files. The original links are above.")
        batch.clear()

    for path in linked_files(answer, card.root):
        if path in card.offered:
            continue
        card.offered.add(path)
        card._guard()
        can_attach = thread.permissions_for(thread.guild.me).attach_files
        preview = None
        if path.suffix[1:].lower() in _HTML:
            try:
                url, size = await card.manager.previews.link(thread.id, card.root, path)
            except OSError:
                notices.add("Local preview unavailable. Check the HTML file and local listener.")
            else:
                card._guard()
                preview = f"[Open in browser]({url})"
                if not can_attach or not size or size > thread.guild.filesize_limit:
                    await thread.send(
                        f"{preview} · {discord.utils.escape_markdown(path.name)}",
                        allowed_mentions=discord.AllowedMentions.none(),
                        silent=True,
                        suppress_embeds=True,
                    )
                    continue
        if not can_attach:
            notices.add("Enable Attach Files for Nightwire to receive linked files.")
            continue
        try:
            version, data = await asyncio.to_thread(
                snapshot, card.root, path, thread.guild.filesize_limit, since=card.started_ns
            )
            card._guard()
            if card.manager._thread(thread.id)["cwd"] != str(card.root):
                return
            if data is None:
                label = discord.utils.escape_markdown(
                    str(path.relative_to(card.root) if path.is_relative_to(card.root) else path)
                )
                await thread.send(
                    f"{preview} · {label}"
                    if preview
                    else f"Attach to this thread? · {label} · available for 1 hour",
                    silent=True,
                    suppress_embeds=True,
                    view=Attach(card.manager, thread.id, card.root, path, version),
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
    if notices:
        await card("\n".join(sorted(notices)))
