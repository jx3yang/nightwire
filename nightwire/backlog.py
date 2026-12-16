"""Durable per-thread FIFO. A turn leaves disk before any agent can run it."""

import asyncio
from collections.abc import Awaitable, Callable
from pathlib import Path

from .media import Screenshot
from .state import State, UserError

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
        CREATE INDEX IF NOT EXISTS backlog_thread ON backlog(tid,seq);
        """)
        self.queues: dict[int, dict[int, Send]] = {}
        self.draining = False
        self._snapshot = None
        self.recovery = asyncio.Lock()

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

    def _enqueue(self, tid, row, prompt, send, *, seq=None):
        image = prompt if isinstance(prompt, Screenshot) else None
        seq = self.db.execute(
            """INSERT INTO backlog
            (seq,tid,guild,channel,interactive,prompt,image,extension)
            VALUES (?,?,?,?,?,?,?,?)""",
            (
                seq,
                str(tid),
                str(self.config.guild_id),
                str(self.config.channel_id),
                row["project"] in self.config.interactive,
                image.text if image else prompt,
                image.data if image else None,
                image.extension if image else None,
            ),
        ).lastrowid
        self.queues.setdefault(tid, {})[seq] = send
        return seq

    def _validate(self, tid):
        row = self._thread(tid)
        cwd = Path(row["cwd"])
        if not cwd.is_dir() or cwd.resolve() != cwd:
            raise UserError("Queue held because the project directory is unavailable.")
        stale = self.db.execute(
            """SELECT 1 FROM backlog WHERE tid=? AND
            (guild<>? OR channel<>? OR interactive<>?)""",
            (
                str(tid),
                str(self.config.guild_id),
                str(self.config.channel_id),
                row["project"] in self.config.interactive,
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
            self.live[tid].eligible.discard(row[0])
        if tid not in self.tasks and not self.pending_count(tid):
            self.queues.pop(tid, None)
            self.record(tid, "Idle")

    def _clear(self, tid):
        self.db.execute("DELETE FROM backlog WHERE tid=?", (str(tid),))
        self.queues.pop(tid, None)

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

    async def recover(self, client) -> dict[int, str]:
        from .discord_bot import valid_thread

        failures = {}
        async with self.recovery:
            self.draining = False
            self._snapshot = None
            for tid in self.thread_ids():
                if self.closed or self.draining:
                    break
                if tid in self.tasks:
                    continue
                state = self.db.execute(
                    "SELECT state FROM activity WHERE tid=?", (str(tid),)
                ).fetchone()
                interrupted = state and state[0] == "Interrupted by restart"
                if interrupted:
                    failures[tid] = "Previous turn interrupted. It was not replayed."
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
