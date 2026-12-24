"""Reconcile gateway events with Discord history without replaying claimed work."""

import asyncio
import logging
from collections import Counter
from time import monotonic, time
from weakref import WeakValueDictionary

import aiohttp
import discord

from .presentation import AttachmentError, with_attachments
from .state import UserError
from .uploads import image_type, read_files

log = logging.getLogger(__name__)


class Inbox:
    def __init__(self, client):
        self.client = client
        self.manager = client.manager
        self.wake = asyncio.Event()
        self.scanning = asyncio.Lock()
        self.locks = WeakValueDictionary()
        self.last_scan = None
        self.last_http = monotonic()
        self.probe_failures = 0
        self.last_gap = None
        self.failed = set()
        self.recovered = 0

    def status(self):
        last = f"<t:{self.last_scan}:R>" if self.last_scan else "pending"
        held = " ".join(f"<#{tid}>" for tid in sorted(self.failed)[:6])
        gap = ""
        if self.last_gap:
            when, seconds = self.last_gap
            gap = f"\nLast watcher delay · {seconds}s late <t:{when}:R>"
        if self.probe_failures:
            gap += f"\nDiscord API · {self.probe_failures} consecutive failed checks"
        return (
            f"History check · {last} · {self.recovered} recovered since startup"
            f" · {len(self.failed)} threads awaiting retry {held}{gap}"
        )

    def http_ok(self):
        if self.probe_failures:
            log.info("Discord API responding again")
        self.last_http = monotonic()
        self.probe_failures = 0

    async def check_connection(self):
        # Gateway heartbeats can continue while the shared REST client is stuck.
        # Probe a different endpoint, independently of the history scan lock.
        if monotonic() - self.last_http < 90:
            return
        try:
            async with asyncio.timeout(15):
                await self.client.fetch_channel(self.client.config.channel_id)
        except (TimeoutError, OSError, aiohttp.ClientConnectionError) as exc:
            if monotonic() - self.last_http < 90:
                return  # A history request succeeded during the probe.
            self.probe_failures += 1
            log.warning(
                "Discord API probe failed (%s), consecutive=%d, active=%d",
                type(exc).__name__,
                self.probe_failures,
                len(self.manager.tasks),
            )
        except discord.HTTPException:
            # A Discord error response still proves the transport is alive.
            self.http_ok()
        except Exception as exc:
            self.probe_failures = 0
            log.warning("Discord API check unavailable (%s)", type(exc).__name__)
        else:
            self.http_ok()

    async def watchdog(self):
        admin = self.client.maintenance
        await admin.booted.wait()
        while True:
            await asyncio.sleep(60)
            await self.check_connection()
            m = self.manager
            if (
                self.probe_failures < 2
                or not admin.control
                or admin.action
                or m.closed
                or m.draining
                or m.tasks
            ):
                continue
            # Don't depend on a Discord send to restart a stalled Discord client.
            log.warning("Discord API stalled. Reconnecting idle worker via supervisor.")
            m.begin_drain()
            admin.exit_code = 76  # Supervisor retries the same release with offline backoff.
            await self.client.close()
            return

    def eligible(self, message):
        from .discord_bot import valid_thread

        cfg = self.client.config
        return (
            message.author.id == cfg.owner_id
            and not message.author.bot
            and message.webhook_id is None
            and message.type in (discord.MessageType.default, discord.MessageType.reply)
            and valid_thread(message.channel, cfg)
        )

    async def accept(self, message, *, recovered=False):
        if not self.eligible(message):
            return False
        tid = message.channel.id
        mid = getattr(message, "id", None)
        m = self.manager
        async with self.locks.setdefault(tid, asyncio.Lock()):
            if mid is not None and m.seen(tid, mid):
                return False
            send = self.client.card(message.channel)
            try:
                parts = message.content.strip().split(maxsplit=1)
                command = parts[0].lower() if parts else ""
                if command in ("!add", "!clearfiles", "!send"):
                    if mid is None:
                        raise AttachmentError("Cannot identify this upload. Please resend.")
                    attachments = message.attachments
                    if command == "!add" and attachments and len(parts) == 1:
                        files = await read_files(attachments)
                        if not self.eligible(message) or (mid is not None and m.seen(tid, mid)):
                            return False
                        count = m.stage_files(tid, mid, files)
                        await send(
                            f"**Staged {count}/100 files** · Add another group with `!add`, finish with `!send instructions` or discard with `!clearfiles`."
                        )
                        return False
                    if command == "!clearfiles" and not attachments and len(parts) == 1:
                        m.stage_files(tid, mid, [])
                        await send("Cleared staged files in this thread.")
                        return False
                    if command != "!send" or attachments:
                        raise AttachmentError(
                            "Attach files with just `!add`. Then send `!send instructions` without attachments, or `!clearfiles` to discard."
                        )
                    prompt = m.staged_prompt(tid, mid, parts[1] if len(parts) > 1 else "")
                else:
                    prompt = await with_attachments(
                        message.content,
                        message.attachments,
                        voice_model=getattr(self.client.config, "voice_model", None),
                    )
            except AttachmentError as exc:
                reason = str(exc)
                if command == "!add":
                    reason += (
                        f" Group skipped. Files still staged in this thread: {m.staged_count(tid)}."
                    )
                await send(reason)
                if mid is not None:
                    m.receipt(tid, mid)
                return False
            if not self.eligible(message):
                raise UserError("Thread access changed. Check /status.")
            await m.reply(
                tid,
                prompt,
                send,
                # Ordinary replies can use the same inputs as the initial turn.
                # Staged batches steer only when all files are images.
                steer=not recovered
                and (command != "!send" or all(image_type(data) for _, data in prompt.files)),
                mid=mid,
                recovered=recovered,
            )
            return True

    async def scan_thread(self, tid):
        from .discord_bot import valid_thread

        m = self.manager
        cursor = m.cursor(tid)
        if cursor is None:
            return 0
        # Bound only Discord I/O. Processing a page (e.g. transcribing audio)
        # must not repeatedly time out at the same message.
        async with asyncio.timeout(30):
            thread = self.client.get_channel(tid) or await self.client.fetch_channel(tid)
            if not valid_thread(thread, self.client.config) or thread.id != tid or thread.locked:
                raise UserError("Cannot check thread history.")
            messages = [
                message
                async for message in thread.history(
                    after=discord.Object(id=cursor), oldest_first=True, limit=100
                )
            ]
        self.http_ok()
        count = 0
        scanned = 0
        for message in messages:
            if m.closed or m.draining or m.cursor(tid) is None:
                break
            if message.channel.id != tid or not valid_thread(message.channel, self.client.config):
                raise UserError("Thread access changed.")
            if await self.accept(message, recovered=True):
                count += 1
                self.recovered += 1
            m.advance(tid, message.id)
            scanned += 1
        if scanned == 100:
            self.wake.set()
        return count

    async def scan(self):
        from .discord_bot import private_parent

        async with self.scanning:
            cfg = self.client.config
            if not private_parent(self.client.get_channel(cfg.channel_id), cfg):
                raise UserError("Check private parent access.")
            m = self.manager
            if m.closed or m.draining:
                return 0
            failed = set(await m.recover(self.client, retry=True))
            before = self.recovered
            # Limit concurrent Discord requests independently of agent turns.
            threads = iter(m.thread_ids())
            errors = Counter()

            async def worker():
                for tid in threads:
                    if m.closed or m.draining:
                        return
                    try:
                        await self.scan_thread(tid)
                    except Exception as exc:
                        failed.add(tid)
                        errors[type(exc).__name__] += 1

            async with asyncio.TaskGroup() as group:
                for _ in range(4):
                    group.create_task(worker())
            for reason, count in errors.items():
                log.warning("History check deferred for %d thread(s) (%s)", count, reason)
            self.failed = failed
            self.last_scan = int(time())
            return self.recovered - before

    async def watch(self):
        await self.client.maintenance.booted.wait()
        # Wall time advances during laptop suspend even on platforms where
        # asyncio's monotonic clock pauses. REST also works during gateway resume.
        last = next_scan = 0
        while True:
            now = time()
            if last and now - last >= 15:
                self.last_gap = (int(now), int(now - last - 5))
                log.warning("Inbox watcher delayed by %ds. Checking history.", self.last_gap[1])
            if self.wake.is_set() or now >= next_scan or not 0 <= now - last < 15:
                self.wake.clear()
                try:
                    await self.scan()
                except Exception as exc:
                    log.warning("Inbox check deferred (%s)", type(exc).__name__)
                next_scan = time() + 60
            last = time()
            try:
                await asyncio.wait_for(self.wake.wait(), 5)
            except TimeoutError:
                pass
