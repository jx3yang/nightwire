"""One active Codex turn. Owner replies can include a screenshot."""

import asyncio
import json
import logging
from contextlib import ExitStack

from .media import Screenshot, codex_input

log = logging.getLogger(__name__)


class Steering:
    def __init__(self, manager, tid, send):
        self.manager = manager
        self.tid = tid
        self.send = send
        self.eligible = set()
        self.images = ExitStack()
        self.proc = None
        self.pending = None
        self.request_id = 100
        self.disabled = False
        self.paused = False

    def start(self, proc, thread, turn):
        self.proc = proc
        self.thread = thread
        self.turn = turn
        self.resume()

    def prepare_followup(self):
        # Completed-message questions continue under a new Codex turn ID.
        self.proc = None
        self.paused = True
        self.disabled = False

    def resume(self):
        self.paused = False
        self.pump()

    def offer(self, seq):
        # A forced separate turn, non-image attachment or recovered message forms a queue boundary.
        if self.manager.pending_count(self.tid) != len(self.eligible) + 1:
            return False
        self.eligible.add(seq)
        self.pump()
        return not self.disabled

    def pump(self):
        """Claim only the FIFO head, synchronously, before handing it to the CLI."""
        m = self.manager
        if (
            self.paused
            or self.disabled
            or self.proc is None
            or self.pending
            or m.draining
            or m.closed
        ):
            return
        if self.tid in m.terminating or m.tasks[self.tid].cancelling():
            return
        seq = m.head(self.tid)
        if seq not in self.eligible:
            return
        prompt, send = m._take(self.tid)
        self.eligible.remove(seq)
        self.request_id += 1
        self.pending = (seq, prompt, send)
        request = {
            "id": self.request_id,
            "method": "turn/steer",
            "params": {
                "threadId": self.thread,
                "expectedTurnId": self.turn,
            },
        }
        try:
            path = None
            if isinstance(prompt, Screenshot):
                # Codex may read the image after acknowledging the steer.
                path = self.images.enter_context(prompt.local_path())
                prompt = prompt.text
            request["params"]["input"] = codex_input(prompt, path)
            self.proc.stdin.write((json.dumps(request) + "\n").encode())
        except (OSError, RuntimeError):
            self.restore()

    def restore(self):
        """Only a definite rejection or unsent request is safe to enqueue again."""
        seq, prompt, send = self.pending
        self.pending = None
        self.disabled = True
        m = self.manager
        if not m.closed and self.tid in m.queues and self.tid not in m.terminating:
            m._enqueue(self.tid, m._owned(self.tid), prompt, send, seq=seq)

    async def notice(self, text):
        try:
            async with asyncio.timeout(5):
                await self.send(text)
        except Exception as exc:
            log.warning("Could not deliver steering notice (%s)", type(exc).__name__)

    async def acknowledge(self, msg):
        if self.pending is None or msg.get("id") != self.request_id:
            return False
        if "error" in msg:
            self.restore()
            await self.notice("Codex declined live input. Queued for the next turn.")
        elif isinstance(msg.get("result"), dict) and msg["result"].get("turnId") == self.turn:
            self.pending = None
            self.pump()
            await self.notice("↪ Added to the current Codex turn.")
        else:
            await self.uncertain()
        return True

    async def complete(self):
        # Completion and the response to a last-second steer can cross in transit.
        self.disabled = True
        if self.pending:
            try:
                async with asyncio.timeout(2):
                    while line := await self.proc.stdout.readline():
                        msg = json.loads(line)
                        if "method" not in msg and await self.acknowledge(msg):
                            return
            except (TimeoutError, ValueError, OSError):
                pass
            await self.uncertain()

    async def uncertain(self):
        self.disabled = True
        if self.pending:
            self.pending = None
            await self.notice(
                "Codex did not confirm the follow-up. Check the answer before resending. It will not be replayed."
            )
