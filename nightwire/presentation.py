"""Discord presentation and owner-supplied prompts."""

import asyncio
import io
import json
import re
from functools import lru_cache
from pathlib import Path
from time import monotonic

import aiohttp
import discord

from . import diagrams, equations
from .config import Config
from .icons import AGENTS
from .media import Screenshot
from .tables import format_tables
from .uploads import (
    INLINE_BYTES,
    NOTICE,
    AttachmentError,
    Uploads,
    image_type,
    inline,
    read_attachment,
    read_files,
)

ANSWER_ATTACHMENT_THRESHOLD = 50_000
VOICE_LIMIT = 2 * 1024 * 1024


@lru_cache(maxsize=1)
def _voice_model(directory: str):
    from faster_whisper import WhisperModel

    return WhisperModel(directory, device="cpu", compute_type="int8", local_files_only=True)


def _transcribe(data: bytes, directory: str) -> str:
    # Decode incrementally so a tiny compressed file cannot expand without bound.
    import av
    import numpy as np

    if not Path(directory).is_dir() or not (Path(directory) / "tokenizer.json").is_file():
        raise AttachmentError("Configure a local Whisper model directory including tokenizer.json.")
    samples = []
    size = 0
    resampler = av.AudioResampler(format="flt", layout="mono", rate=16000)
    with av.open(io.BytesIO(data), format="ogg") as src:
        for frame in src.decode(audio=0):
            for mono in resampler.resample(frame):
                size += mono.samples
                if size > 16000 * 120:
                    raise AttachmentError("Voice notes must be under two minutes.")
                samples.append(mono.to_ndarray().reshape(-1))
    if not samples:
        raise AttachmentError("I couldn't hear any speech. Try another recording.")
    segments, _ = _voice_model(directory).transcribe(np.concatenate(samples), vad_filter=True)
    result = " ".join(segment.text.strip() for segment in segments).strip()
    if not result or len(result) > 8000:
        raise AttachmentError("I couldn't transcribe this note. Try a shorter recording.")
    return result


async def with_attachments(
    text: str, attachments, *, voice_model: str | None = None
) -> str | Screenshot | Uploads:
    if not attachments:
        if not text.strip():
            raise AttachmentError("Send a message with instructions.")
        return text
    # A regular Ogg upload is file data, not a spoken instruction.
    is_voice = getattr(attachments[0], "is_voice_message", None)
    if len(attachments) == 1 and is_voice and is_voice() is True:
        if not voice_model:
            raise AttachmentError("Voice notes are disabled. Send a text message instead.")
        if attachments[0].size > VOICE_LIMIT:
            raise AttachmentError("Send a voice note up to 2 MiB.")
        data = await read_attachment(attachments[0], VOICE_LIMIT)
        try:
            transcript = await asyncio.to_thread(_transcribe, data, voice_model)
        except AttachmentError:
            raise
        except Exception:
            raise AttachmentError(
                "Transcription failed. Check faster-whisper and the local model."
            ) from None
        return f"{text}\n{transcript}".strip()
    files = await read_files(attachments)
    if len(files) == 1 and (image := image_type(files[0][1])):
        return Screenshot(
            text if text.strip() else "[Image attached without a caption.]", files[0][1], image
        )
    if not text.strip():
        text = "[Files attached without a caption.]"
    if sum(len(data) for _, data in files) <= INLINE_BYTES:
        entries = []
        for name, data in files:
            body = inline(data)
            if body is None:
                break
            entries.append({"filename": name, "content": body})
        else:
            return text + NOTICE + json.dumps(entries, ensure_ascii=False)
    return Uploads(text, files)


_MARKDOWN_LINK = re.compile(r"\[[^\[\]\n]*\]\((?:[^()\n]|\([^()\n]*\))+\)")


def chunks(text: str):
    """Reopen ordinary Markdown code blocks when a response spans messages."""
    text = text.strip()
    fence = ""
    offset = 0
    while offset < len(text):
        prefix = fence + "\n" if fence else ""
        budget = 2000 - len(prefix.encode("utf-16-le")) // 2 - 4
        window = text[offset : offset + budget].encode("utf-16-le")
        size = len(window[: budget * 2].decode("utf-16-le", "ignore"))
        end = offset + size
        if end < len(text):
            cut = text.rfind("\n", offset + size // 2, end)
            if cut >= 0:
                end = cut + 1
            elif not fence:
                # Keep an ordinary paragraph and its Markdown links readable on mobile.
                space = text.rfind(" ", offset + size // 2, end)
                if space >= 0:
                    end = space + 1
                start = text.rfind("[", offset, end)
                if start > offset and (link := _MARKDOWN_LINK.match(text, start)):
                    if link.end() > end and len(link[0].encode("utf-16-le")) <= 3992:
                        end = start
        body = text[offset:end]
        for match in re.finditer(r"^ {0,3}```([a-zA-Z0-9_+.#-]{0,48})[ \t]*\r?$", body, re.M):
            if match.start() or not offset or text[offset - 1] == "\n":
                fence = "" if fence else match.group().strip()
        if body.strip():
            yield prefix + body + ("\n```" if fence else "")
        offset = end


def matches_rendered_answer(source, answer, heading, owner_id):
    """Only accept a full match after the same formatting and Discord message breaks."""
    for prefix in (heading, f"<@{owner_id}> " + heading):
        parts = []
        for prose, display in equations.sections(source):
            body = ("" if parts else prefix) + format_tables(prose)
            messages = list(chunks(body))
            if display:
                caption = messages.pop() if messages else ""
                block = (
                    display.block
                    if isinstance(display, diagrams.Diagram)
                    else r"\[" + display + r"\]"
                )
                messages.append(caption + "\n" + block)
            parts.extend(messages)
        if "\n".join(parts).removeprefix(prefix.rstrip()).strip() == answer.strip():
            return True
    return False


async def last_answer(thread, bot_id, owner_id):
    """Recover the latest answer from Discord without storing a local transcript."""
    headings = {
        f"**{badge}{suffix}**"
        for badge in AGENTS.values()
        for suffix in ("", " · Independent review")
    }
    parts = []
    async for message in thread.history(limit=None, oldest_first=False):
        # Cards, commentary, file offers and automatic uploads are silent.
        if (
            message.author.id != bot_id
            or message.webhook_id is not None
            or message.flags.suppress_notifications
            or message.components
        ):
            parts.clear()
            continue
        text = message.content
        prefix = f"<@{owner_id}> "
        if text.removeprefix(prefix).partition("\n")[0] in headings:
            text = text.removeprefix(prefix)
        heading = text.partition("\n")[0]
        if text.startswith(
            (
                "**Redirected**",
                "**New lead ·",
                "**Waiting for your decision**",
                "Queued ",
                "A linked file ",
                "Discord couldn't ",
                "Enable Attach Files ",
            )
        ):
            parts.clear()
            continue
        for file in message.attachments:
            if (
                file.filename == "nightwire-answer.md"
                and heading in headings
                and text.endswith("**Full response attached** · Markdown")
            ):
                return heading + "\n", (await file.read()).decode()
            if re.fullmatch(r"mermaid-\d+\.png", file.filename):
                text += "\n" + diagrams.original(await file.read())
            if re.fullmatch(r"equation-\d+\.png", file.filename) and file.description:
                formula = file.description
                if len(formula) == 512:
                    formula = equations.original(await file.read()) or formula
                text += "\n\\[" + formula + "\\]"
        if heading in headings:
            body = text[len(heading) :].lstrip("\n")
            return heading + "\n", "\n".join([body, *reversed(parts)]).strip()
        if text:
            parts.append(text)
    return None


class TurnCard:
    """One live message per turn. Only explicit bot-authored mentions can ping the owner."""

    def __init__(
        self,
        thread: discord.Thread,
        config: Config,
        *,
        notify: bool | None = None,
        title: str = "Nightwire",
        controls: discord.ui.View | None = None,
    ):
        self.thread = thread
        self.config = config
        self.notify = notify
        self.title = title
        self.answer_heading = ""
        self.controls = controls
        self.message = None
        self.started = monotonic()
        self.last_edit = 0.0
        self.summary = ""
        self.activity = ""
        self.done = False
        self._lock = asyncio.Lock()

    def _guard(self):
        from .discord_bot import valid_thread
        from .manager import UserError

        if not valid_thread(self.thread, self.config):
            raise UserError("Thread access changed. Check the channel permissions.")

    async def __call__(self, text, *, heading="", ping_owner=False):
        mentions = discord.AllowedMentions.none()
        if ping_owner:
            owner = discord.Object(id=self.config.owner_id)
            heading = f"<@{owner.id}> " + heading
            mentions.users = [owner]

        async def post(content, **kwargs):
            nonlocal mentions
            self._guard()
            await self.thread.send(
                content, allowed_mentions=mentions, suppress_embeds=True, **kwargs
            )
            # Consume the ping only once delivery succeeds, including file fallbacks.
            mentions = discord.AllowedMentions.none()

        if len(text) > ANSWER_ATTACHMENT_THRESHOLD:
            self._guard()
            if self.thread.permissions_for(self.thread.guild.me).attach_files:
                preview = next(chunks(format_tables(text)[:700]), "")
                try:
                    with io.BytesIO(text.encode()) as data:
                        file = discord.File(data, filename="nightwire-answer.md")
                        await post(
                            heading + preview + "\n\n**Full response attached** · Markdown",
                            file=file,
                        )
                    return
                except (discord.HTTPException, aiohttp.ClientError, OSError):
                    pass  # Deliver the full answer as normal messages instead.
        for index, (prose, display) in enumerate(equations.sections(text), 1):
            body = heading + format_tables(prose)
            heading = ""
            if display:
                diagram = isinstance(display, diagrams.Diagram)
                renderer = diagrams.render if diagram else equations.render
                kind = "mermaid" if diagram else "equation"
                self._guard()
                if self.thread.permissions_for(self.thread.guild.me).attach_files:
                    try:
                        png = await asyncio.to_thread(renderer, display)
                    except Exception:
                        # A renderer or font failure must not lose the rest of the answer.
                        png = None
                    if png:
                        parts = list(chunks(body))
                        caption = parts.pop() if parts else None
                        for part in parts:
                            await post(part)
                        self._guard()
                        try:
                            with io.BytesIO(png) as data:
                                image = discord.File(
                                    data,
                                    filename=f"{kind}-{index}.png",
                                    description=display.source[:512] if diagram else display[:512],
                                )
                                await post(caption, file=image)
                            continue
                        except (discord.HTTPException, aiohttp.ClientError, OSError):
                            body = caption or ""
                body += "\n" + (display.block if diagram else equations.readable(display))
            for part in chunks(body):
                await post(part)

    async def _render(self, state):
        self._guard()
        seconds = max(0, int(monotonic() - self.started))
        duration = f"{seconds // 60}m {seconds % 60:02d}s" if seconds >= 60 else f"{seconds}s"
        content = f"**{self.title[:80]}**  ·  {state}  ·  `{duration}`\n> {self.summary[:200]}"
        if self.activity and not self.done:
            content += "\n> " + " ".join(self.activity.split())[:500]
        kwargs = dict(
            allowed_mentions=discord.AllowedMentions.none(),
            view=None if self.done else self.controls,
        )
        if self.message:
            try:
                await self.message.edit(content=content, **kwargs)
                return
            except discord.NotFound:
                self.message = None
        self.message = await self.thread.send(content, silent=True, suppress_embeds=True, **kwargs)

    async def start(self, text):
        self.started = monotonic()
        self.summary = text.removesuffix(" · Working…")
        await self._render("🟡 Working")

    async def commentary(self, text):
        for part in chunks(format_tables(text)):
            if self.done:
                return
            self._guard()
            await self.thread.send(
                part,
                silent=True,
                allowed_mentions=discord.AllowedMentions.none(),
                suppress_embeds=True,
            )

    async def progress(self, label):
        async with self._lock:
            if self.done or monotonic() - self.last_edit < 2:
                return
            self.activity = label
            self.last_edit = monotonic()
            try:
                await self._render("🟡 Working")
            except (discord.HTTPException, aiohttp.ClientError, OSError):
                pass  # Transient progress failures should not cancel a model turn.

    async def _end(self, state, notice=None):
        async with self._lock:
            self.done = True
            if self.controls:
                self.controls.stop()
            try:
                await self._render(state)
            except (discord.HTTPException, aiohttp.ClientError, OSError):
                pass
            if notice and self.notify:
                self._guard()
                owner = discord.Object(id=self.config.owner_id)
                allowed = discord.AllowedMentions(
                    everyone=False, roles=False, users=[owner], replied_user=False
                )
                try:
                    await self.thread.send(
                        f"<@{owner.id}> {notice}", allowed_mentions=allowed, suppress_embeds=True
                    )
                except (discord.HTTPException, aiohttp.ClientError, OSError):
                    pass

    async def finish(self, answer):
        await self._end("🟢 Complete")
        await self.answer(answer, heading=self.answer_heading, ping_owner=self.notify is not False)

    async def answer(self, text, *, heading="", ping_owner=False):
        await self(text, heading=heading, ping_owner=ping_owner)

    async def fail(self, reason):
        await self._end("🔴 Failed", "This turn needs attention.")
        await self(reason)

    async def stop(self):
        await self._end("⚪ Stopped")
