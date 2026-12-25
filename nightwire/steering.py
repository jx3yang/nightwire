"""One active Codex turn. Owner replies can include files."""

import asyncio
import json
import logging
from contextlib import ExitStack
from dataclasses import dataclass, field
from time import monotonic, time
from uuid import uuid4

from . import telemetry

from .media import codex_input
from .uploads import prepare_input

log = logging.getLogger(__name__)


@dataclass
class Receipt:
    mid: int | None
    client_id: str = field(default_factory=lambda: str(uuid4()))
    accepted: int | None = None
    recorded: int | None = None
    message: object | None = None

    def text(self):
        label = f"↪ Codex accepted <t:{self.accepted}:T>"
        if self.recorded is None:
            return label + " · Turn entry unconfirmed"
        return label + f" · Recorded in this turn <t:{self.recorded}:T> · Action unverified"


class Steering:
    def __init__(self, manager, tid, send):
        self.manager = manager
        self.tid = tid
        self.send = send
        # The initial prompt stays durable while Discord posts the working card.
        # It belongs to this turn, never to the queue of later instructions.
        self.starting = manager.head(tid)
        self.eligible = {}
        self.waiting_ids = {}
        self.receipts = {}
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
        self.awaiting_text = monotonic()
        self.receipts.clear()
        self.resume()

    def prepare_followup(self):
        # Completed-message questions continue under a new Codex turn ID.
        self.proc = None
        self.paused = True
        self.disabled = False

    def resume(self):
        self.paused = False
        self.pump()

    def offer(self, seq, mid):
        # A forced separate turn, staged batch or recovered message forms a queue boundary.
        reserved = int(self.starting is not None and self.manager.head(self.tid) == self.starting)
        if self.manager.pending_count(self.tid) != reserved + len(self.eligible) + 1:
            return False
        self.eligible[seq] = mid
        self.pump()
        return not self.disabled

    def flush(self):
        """Explicitly convert waiting separate turns into ordered live requests."""
        waiting = [seq for seq in self.manager.queues[self.tid] if seq != self.starting]
        if not waiting:
            return "One follow-up is awaiting Codex confirmation." if self.pending else "No pending replies."
        for seq in waiting:
            self.eligible.setdefault(seq, self.waiting_ids.pop(seq, None))
        self.pump()
        if self.disabled:
            return "Live delivery failed. Check /queue for remaining replies."
        status = "Waiting for your decision." if self.paused else (
            "Waiting for Codex to connect." if self.proc is None else "Sending in order."
        )
        return f"Live delivery requested ({len(waiting)}). {status} Watch for Codex receipts."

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
        receipt = Receipt(self.eligible.pop(seq))
        self.receipts[receipt.client_id] = receipt
        self.request_id += 1
        self.pending = (seq, prompt, send, receipt)
        request = {
            "id": self.request_id,
            "method": "turn/steer",
            "params": {
                "threadId": self.thread,
                "expectedTurnId": self.turn,
                "clientUserMessageId": receipt.client_id,
            },
        }
        try:
            # Keep files available after acknowledgement until the turn ends.
            prompt, path = prepare_input(prompt, self.images)
            request["params"]["input"] = codex_input(prompt, path)
            self.sent_at = monotonic()
            self.proc.stdin.write((json.dumps(request) + "\n").encode())
        except (OSError, RuntimeError):
            self.restore()

    def restore(self):
        """Only a definite rejection or unsent request is safe to enqueue again."""
        seq, prompt, send, receipt = self.pending
        self.receipts.pop(receipt.client_id, None)
        self.pending = None
        self.disabled = True
        m = self.manager
        if not m.closed and self.tid in m.queues and self.tid not in m.terminating:
            m._enqueue(self.tid, m._owned(self.tid), prompt, send, seq=seq)

    async def notice(self, text, receipt=None):
        try:
            async with asyncio.timeout(5):
                if receipt and receipt.mid and hasattr(type(self.send), "steering_notice"):
                    receipt.message = await self.send.steering_notice(
                        receipt.mid, text, receipt.message
                    )
                else:
                    await self.send(text)
        except Exception as exc:
            log.warning("Could not deliver steering notice (%s)", type(exc).__name__)

    async def observe(self, method, params):
        # A matching userMessage is evidence of a turn entry only. Never infer
        # model behavior from subsequent tools, answer text or elapsed time.
        if params.get("threadId") != self.thread or params.get("turnId") != self.turn:
            return
        item = params.get("item", {})
        if self.awaiting_text is not None and (
            (method == "item/agentMessage/delta" and params.get("delta"))
            or (method == "item/completed" and item.get("type") == "agentMessage" and item.get("text"))
        ):
            telemetry.record(self.manager, first_text=monotonic() - self.awaiting_text)
            self.awaiting_text = None
        if method not in ("item/started", "item/completed"):
            return
        client_id = item.get("clientId")
        if item.get("type") != "userMessage" or not isinstance(client_id, str):
            return
        receipt = self.receipts.get(client_id)
        if not receipt or receipt.recorded is not None:
            return
        receipt.recorded = int(time())
        if receipt.accepted is not None:
            self.receipts.pop(client_id)
            await self.notice(receipt.text(), receipt)

    async def acknowledge(self, msg):
        if self.pending is None or msg.get("id") != self.request_id:
            return False
        receipt = self.pending[3]
        if "error" in msg:
            self.restore()
            await self.notice("Codex declined live input. Queued for the next turn.", receipt)
        elif isinstance(msg.get("result"), dict) and msg["result"].get("turnId") == self.turn:
            telemetry.record(self.manager, steer=monotonic() - self.sent_at)
            receipt.accepted = int(time())
            if receipt.recorded is not None:
                self.receipts.pop(receipt.client_id)
            self.pending = None
            self.pump()
            await self.notice(receipt.text(), receipt)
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
                        if "method" in msg:
                            await self.observe(msg["method"], msg.get("params", {}))
                        elif await self.acknowledge(msg):
                            return
            except (TimeoutError, ValueError, OSError):
                pass
            await self.uncertain()

    async def uncertain(self):
        self.disabled = True
        if self.pending:
            receipt = self.pending[3]
            self.receipts.pop(receipt.client_id, None)
            self.pending = None
            await self.notice(
                "Codex did not confirm the follow-up. Check the answer before resending. It will not be replayed.",
                receipt,
            )
