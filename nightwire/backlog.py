"""Durable per-thread FIFO. A turn leaves disk before any agent can run it."""

import asyncio
from collections.abc import Awaitable, Callable
from datetime import UTC, datetime
from pathlib import Path

from discord.utils import time_snowflake

from .media import Screenshot
from .state import UNDELIVERED, State, UserError
from .uploads import BATCH_BYTES, BATCH_FILES, AttachmentError, Uploads

Send = Callable[[str], Awaitable[None]]


class Backlog(State):
    def open_queue(self):
        self.db.executescript("""
        PRAGMA secure_delete=ON;
        CREATE TABLE IF NOT EXISTS backlog (
            seq INTEGER PRIMARY KEY AUTOINCREMENT,
            tid TEXT NOT NULL, guild TEXT NOT NULL, channel TEXT NOT NULL,
            interactive INTEGER NOT NULL, prompt TEXT NOT NULL,
            image BLOB, extension TEXT);
        CREATE TABLE IF NOT EXISTS staged_files (
            tid TEXT, mid INTEGER, position INTEGER, filename TEXT, data BLOB,
            PRIMARY KEY(tid,mid,position));
        CREATE TABLE IF NOT EXISTS inbox_activation (
            owner TEXT PRIMARY KEY, guild TEXT, channel TEXT, release TEXT);
        CREATE TABLE IF NOT EXISTS discord_cursor (
            tid TEXT PRIMARY KEY, guild TEXT, channel TEXT, last_id INTEGER NOT NULL);
        CREATE TABLE IF NOT EXISTS discord_receipts (
            tid TEXT, mid INTEGER, PRIMARY KEY(tid,mid));
        CREATE INDEX IF NOT EXISTS backlog_thread ON backlog(tid,seq);
        """)
        self.boot_cursor = time_snowflake(datetime.now(UTC), high=True)
        self.queues: dict[int, dict[int, Send]] = {}
        self.draining = False
        self._snapshot = None
        self.recovery = asyncio.Lock()

    def activate_inbox(self, release, predecessor):
        """Only trust receipts from a worker that actually owned the gateway."""
        cfg = self.config
        scope = (str(cfg.owner_id), str(cfg.guild_id), str(cfg.channel_id))
        with self.db:
            self.db.execute("BEGIN IMMEDIATE")
            tracked = self.db.execute(
                "SELECT release FROM inbox_activation WHERE owner=? AND guild=? AND channel=?",
                scope,
            ).fetchone()
            # Failed pre-migration trials may have seeded positions while an older
            # bot subsequently handled those replies without issuing receipts.
            continuous = tracked is not None and tracked[0] == predecessor
            for tid in self.thread_ids():
                if not continuous or self.cursor(tid) is None:
                    self.reset_cursor(tid, self.boot_cursor)
            self.db.execute(
                "INSERT OR REPLACE INTO inbox_activation VALUES (?,?,?,?)", (*scope, release)
            )

    def cursor(self, tid):
        row = self.db.execute(
            "SELECT last_id FROM discord_cursor WHERE tid=? AND guild=? AND channel=?",
            (str(tid), str(self.config.guild_id), str(self.config.channel_id)),
        ).fetchone()
        return row[0] if row else None

    def reset_cursor(self, tid, boundary=None):
        self.db.execute(
            "INSERT OR REPLACE INTO discord_cursor VALUES (?,?,?,?)",
            (
                str(tid),
                str(self.config.guild_id),
                str(self.config.channel_id),
                boundary or time_snowflake(datetime.now(UTC), high=True),
            ),
        )

        self.db.execute(
            "DELETE FROM discord_receipts WHERE tid=? AND mid<=?", (str(tid), self.cursor(tid))
        )

    def seen(self, tid, mid):
        cursor = self.cursor(tid)
        return cursor is not None and (
            mid <= cursor
            or bool(
                self.db.execute(
                    "SELECT 1 FROM discord_receipts WHERE tid=? AND mid=?", (str(tid), mid)
                ).fetchone()
            )
        )

    def advance(self, tid, mid):
        # Only an oldest-first history scan can move this boundary. A newer gateway
        # event may arrive before an older message missing from the same thread.
        self.db.execute(
            "UPDATE discord_cursor SET last_id=max(last_id,?) WHERE tid=?", (mid, str(tid))
        )
        self.db.execute("DELETE FROM discord_receipts WHERE tid=? AND mid<=?", (str(tid), mid))

    def receipt(self, tid, mid):
        self.db.execute("INSERT OR IGNORE INTO discord_receipts VALUES (?,?)", (str(tid), mid))

    def pending_count(self, tid=None):
        if tid is None:
            return self.db.execute(
                """SELECT count(*) FROM backlog b JOIN threads t
                ON b.tid=t.id WHERE t.owner=?""",
                (str(self.config.owner_id),),
            ).fetchone()[0]
        return self.db.execute("SELECT count(*) FROM backlog WHERE tid=?", (str(tid),)).fetchone()[
            0
        ]

    def staged_count(self, tid):
        self._owned(tid)
        return self.db.execute(
            "SELECT count(*) FROM staged_files WHERE tid=?", (str(tid),)
        ).fetchone()[0]

    def stage_files(self, tid, mid, files):
        self._validate(tid)
        key = (str(tid),)
        count, size = self.db.execute(
            "SELECT count(*),coalesce(sum(length(data)),0) FROM staged_files WHERE tid=?", key
        ).fetchone()
        count += len(files)
        if count > BATCH_FILES or size + sum(len(data) for _, data in files) > BATCH_BYTES:
            raise AttachmentError(
                "Batch exceeds 100 files or 40 MiB. Nothing added. Use !send or !clearfiles first."
            )
        with self.db:
            self.db.execute("BEGIN IMMEDIATE")
            self.receipt(tid, mid)
            if not files:
                self.db.execute("DELETE FROM staged_files WHERE tid=? AND mid<?", (str(tid), mid))
                return 0
            self.db.executemany(
                "INSERT INTO staged_files VALUES (?,?,?,?,?)",
                [(str(tid), mid, i, name, data) for i, (name, data) in enumerate(files)],
            )
        return count

    def staged_prompt(self, tid, mid, text):
        self._validate(tid)
        files = [
            (r[0], r[1])
            for r in self.db.execute(
                "SELECT filename,data FROM staged_files WHERE tid=? AND mid<? ORDER BY mid,position",
                (str(tid), mid),
            )
        ]
        if not files:
            raise AttachmentError("No staged files. Attach up to 10 files with !add first.")
        return Uploads(text or "[Files attached without a caption.]", files, staged_before=mid)

    def _enqueue(self, tid, row, prompt, send, *, seq=None, mid=None):
        with self.db:
            self.db.execute("BEGIN IMMEDIATE")
            if mid is not None:
                self.receipt(tid, mid)
            seq = self._insert(tid, row, prompt, seq)
        self.queues.setdefault(tid, {})[seq] = send
        return seq

    def _insert(self, tid, row, prompt, seq):
        data = extension = None
        if isinstance(prompt, Uploads):
            data, extension = prompt.pack(), "uploads"
            # A delayed history replay must never consume a newer upload.
            if prompt.staged_before is not None and seq is None:
                self.db.execute(
                    "DELETE FROM staged_files WHERE tid=? AND mid<?",
                    (str(tid), prompt.staged_before),
                )
            prompt = prompt.text
        elif isinstance(prompt, Screenshot):
            data, extension, prompt = prompt.data, prompt.extension, prompt.text
        return self.db.execute(
            """INSERT INTO backlog
            (seq,tid,guild,channel,interactive,prompt,image,extension)
            VALUES (?,?,?,?,?,?,?,?)""",
            (
                seq,
                str(tid),
                str(self.config.guild_id),
                str(self.config.channel_id),
                self.permission_mode(row) == "ask",
                prompt,
                data,
                extension,
            ),
        ).lastrowid

    def _validate(self, tid):
        row = self._thread(tid)
        cwd = Path(row["cwd"])
        if not cwd.is_dir() or cwd.resolve() != cwd:
            raise UserError("Queue held because the working directory is unavailable.")
        stale = self.db.execute(
            """SELECT 1 FROM backlog WHERE tid=? AND
            (guild<>? OR channel<>?)""",
            (
                str(tid),
                str(self.config.guild_id),
                str(self.config.channel_id),
            ),
        ).fetchone()
        if stale:
            raise UserError(
                "Queue held because Discord or permission settings changed. Use /stop to clear it."
            )
        return row

    @staticmethod
    def _decode(item):
        if item["image"] is None:
            return item["prompt"]
        if item["extension"] == "uploads":
            return Uploads.unpack(item["prompt"], item["image"])
        if item["extension"] not in ("jpeg", "png"):
            raise UserError("Unexpected attachment. Use /stop to clear the queue.")
        return Screenshot(item["prompt"], item["image"], item["extension"])

    def pending(self, tid):
        self._validate(tid)
        return [
            self._decode(item)
            for item in self.db.execute(
                "SELECT * FROM backlog WHERE tid=? ORDER BY seq", (str(tid),)
            )
        ]

    def queue_page(self, tid, page):
        self._validate(tid)
        total = self.pending_count(tid)
        if not total:
            return "No pending replies."
        size = 6  # Even six all-emoji previews fit in one Discord response.
        pages = (total + size - 1) // size
        page = min(max(1, page), pages)
        offset = (page - 1) * size
        rows = self.db.execute(
            "SELECT substr(prompt,1,512) FROM backlog WHERE tid=? ORDER BY seq LIMIT ? OFFSET ?",
            (str(tid), size, offset),
        )
        lines = [f"**{total} queued** · Page {page}/{pages}"] if pages > 1 else []
        for index, (text,) in enumerate(rows, offset + 1):
            lines.append(f"{index}. {' '.join(text.split())[:125]}")
        return "\n".join(lines)

    def drop(self, tid, index):
        self._validate(tid)
        row = self.db.execute(
            "SELECT seq FROM backlog WHERE tid=? ORDER BY seq LIMIT 1 OFFSET ?", (str(tid), index)
        ).fetchone()
        if not row or index < 0:
            raise UserError("No such queued reply.")
        self.db.execute("DELETE FROM backlog WHERE seq=?", (row[0],))
        self.queues.get(tid, {}).pop(row[0], None)
        if tid in self.live:
            self.live[tid].eligible.pop(row[0], None)
        if tid not in self.tasks and not self.pending_count(tid):
            self.queues.pop(tid, None)
            self.record(tid, "Idle")

    def _clear(self, tid):
        # Files staged with !add are not part of the queue until !send.
        self.db.execute("DELETE FROM backlog WHERE tid=?", (str(tid),))
        self.queues.pop(tid, None)

    def head(self, tid):
        row = self.db.execute(
            "SELECT seq FROM backlog WHERE tid=? ORDER BY seq LIMIT 1", (str(tid),)
        ).fetchone()
        return row[0] if row else None

    def _take(self, tid):
        self._validate(tid)
        item = self.db.execute(
            "SELECT * FROM backlog WHERE tid=? ORDER BY seq LIMIT 1", (str(tid),)
        ).fetchone()
        if not item:
            return None
        seq = item["seq"]
        prompt = self._decode(item)
        send = self.queues[tid].pop(seq)
        # If the process dies at any point after this transaction, only
        # *subsequent* prompts remain and require explicit confirmation.
        with self.db:
            self.db.execute("BEGIN IMMEDIATE")
            if not self.db.execute("DELETE FROM backlog WHERE seq=?", (seq,)).rowcount:
                raise UserError("Queued request was already claimed.")
            self.record(tid, "Running")
        return prompt, send

    def begin_drain(self):
        """Synchronously close admission and snapshot tasks before scheduling maintenance."""
        self.draining = True
        if self._snapshot is None:
            self._snapshot = self.tasks.copy()

    async def quiesce(self, force=False):
        self.begin_drain()
        active = self._snapshot
        tasks = list(active.values())
        if force:
            for task in tasks:
                if not task.cancelling():
                    task.cancel()
        if tasks:
            # A canceled administrative request must not abort the active turns.
            await asyncio.wait(tasks)
        failed = set()
        for tid, task in active.items():
            state = self.db.execute(
                "SELECT state FROM activity WHERE tid=?", (str(tid),)
            ).fetchone()
            if (
                task.cancelled()
                or task.exception()
                or task.result() is False
                or not state
                or state[0] in ("Failed", "Stopped", "Interrupted by restart")
            ):
                failed.add(tid)
        return failed

    def _spawn(self, tid, row):
        self.record(tid, "Queued")
        task = asyncio.create_task(self._drain(tid, row))
        self.tasks[tid] = task
        task.add_done_callback(lambda done: self._cleanup(tid, done))

    def resume_queue(self, tid):
        row = self._validate(tid)
        if self.draining or tid in self.tasks:
            raise UserError("Wait for the current turn or restart to finish.")
        if not self.pending_count(tid):
            raise UserError("No pending replies.")
        if len(self.queues.get(tid, {})) != self.pending_count(tid):
            raise UserError("Cannot restore this thread yet. Check permissions and retry.")
        self._spawn(tid, row)
        return "Resuming pending replies. Interrupted work will not be replayed."

    async def recover(self, client, *, retry=False) -> dict[int, str]:
        from .discord_bot import valid_thread

        failures = {}
        async with self.recovery:
            if not retry:
                self.draining = False
                self._snapshot = None
            for tid in self.thread_ids():
                if self.closed or self.draining:
                    break
                if tid in self.tasks:
                    continue
                if retry and len(self.queues.get(tid, {})) == self.pending_count(tid):
                    continue
                state = self.db.execute(
                    "SELECT state FROM activity WHERE tid=?", (str(tid),)
                ).fetchone()
                interrupted = state and state[0] == "Interrupted by restart"
                if interrupted:
                    failures[tid] = "Previous turn interrupted. It was not replayed."
                if state and state[0] == UNDELIVERED:
                    interrupted = True
                    failures[tid] = UNDELIVERED
                if not self.pending_count(tid):
                    continue
                if state and state[0] == "Failed":
                    interrupted = True
                    failures[tid] = "Previous turn failed."
                try:
                    self._validate(tid)
                    thread = client.get_channel(tid) or await client.fetch_channel(tid)
                    if self.closed or self.draining:
                        break
                    if tid in self.tasks or not self.pending_count(tid):
                        continue
                    if not valid_thread(thread, self.config) or thread.locked or thread.id != tid:
                        raise UserError("Queue held. Check private thread access.")
                    self._validate(tid)
                    self.queues[tid] = {
                        seq: client.card(thread)
                        for (seq,) in self.db.execute(
                            "SELECT seq FROM backlog WHERE tid=? ORDER BY seq", (str(tid),)
                        )
                    }
                    if interrupted:
                        failures[tid] += " Review /queue, then /queue resume:True or /stop."
                    else:
                        self.resume_queue(tid)
                except UserError as exc:
                    failures[tid] = str(exc)
                except Exception:
                    failures[tid] = "Queue held. Could not verify thread access."
                if (
                    not self.closed
                    and tid in failures
                    and not interrupted
                    and self.pending_count(tid)
                ):
                    self.record(tid, "Queue held")
        return failures
