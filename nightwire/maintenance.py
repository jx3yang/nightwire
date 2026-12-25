"""Owner-authorized handoffs. The worker never invokes git, pip, or a shell."""

import asyncio
import json
import logging
import os
import time
from pathlib import Path

import discord

from . import koji_runner, runners, telemetry
from .state import UserError

log = logging.getLogger(__name__)
MAINTENANCE_EXIT = 75
ACTIONS = {
    "restart": "Restart",
    "local": "Local update",
    "update": "GitHub update",
    "rollback": "Rollback",
    "recovery": "Crash recovery",
}


def watch_stop(task):
    """Windows TerminateProcess cannot deliver an asyncio cancellation."""
    if control := os.getenv("NIGHTWIRE_CONTROL"):
        marker = Path(control) / "stop"
        loop = task.get_loop()

        def check():
            if task.done():
                return
            if marker.exists():
                task.cancel()
            else:
                loop.call_later(0.25, check)

        check()


class Maintenance:
    def __init__(self, client):
        self.client = client
        self.manager = client.manager
        self.config = client.config
        self.started = time.monotonic()
        control = os.getenv("NIGHTWIRE_CONTROL")
        self.control = Path(control) if control else None
        self.release = os.getenv("NIGHTWIRE_RELEASE", "development")
        self.previous = os.getenv("NIGHTWIRE_PREVIOUS")
        self.source = os.getenv("NIGHTWIRE_SOURCE")
        self.trial = os.getenv("NIGHTWIRE_TRIAL") == "1"
        self.booted = asyncio.Event()
        self.boot_lock = asyncio.Lock()
        self.task = None
        self.action = None
        self.committed = False
        self.exit_code = 0
        self.held = {}
        self.phase = "login"
        self.report_lock = asyncio.Lock()

    def startup_phase(self, phase, failure=None):
        """Keep a sanitized last-trial record even with an older launcher."""
        self.phase = phase
        if self.trial and self.control:
            directory = self.control.parent
            try:
                tmp = directory / "last-trial.tmp"
                tmp.write_text(
                    json.dumps(
                        {
                            "release": self.release,
                            "phase": phase,
                            "time": int(time.time()),
                            "failure": failure,
                        }
                    )
                )
                tmp.replace(directory / "last-trial.json")
            except OSError:
                log.warning("Could not persist startup phase")

    def health(self):
        manager = self.manager
        seconds = int(time.monotonic() - self.started)
        live = "supervised" if self.control else "standalone"
        db = "OK" if manager.db.execute("SELECT 1").fetchone()[0] == 1 else "error"
        available = [a for a in ("codex", "claude") if runners.executable(a)]
        if koji_runner.installed():
            available.append("koji")
        agents = ", ".join(available) or "none found"
        state = f"{ACTIONS[self.action]} pending" if self.action else "Online"
        return (
            f"**Nightwire · {state}** · {live}\n"
            f"Running `{self.release}` · Previous `{self.previous or 'none'}`\n"
            f"Uptime {seconds // 3600}h {seconds // 60 % 60}m {seconds % 60}s · Database {db}\n"
            f"CLI binaries · {agents}\n"
            f"{len(manager.tasks)} active threads · {manager.pending_count()} pending replies"
        )

    async def ready(self):
        """Promote only after Discord login, command sync, database and channel checks."""
        from .discord_bot import private_parent

        async with self.boot_lock:
            if self.booted.is_set():
                return
            manager = self.manager
            self.startup_phase("database")
            if manager.db.execute("PRAGMA quick_check(1)").fetchone()[0] != "ok":
                raise RuntimeError("Database check failed")
            parent = self.client.get_channel(self.config.channel_id)
            if self.trial:
                self.startup_phase("private channel")
                if not private_parent(parent, self.config):
                    raise RuntimeError("Configured private channel unavailable")
                self.startup_phase("bot permissions")
                perms = parent.permissions_for(parent.guild.me)
                if not all(
                    (
                        perms.view_channel,
                        perms.send_messages,
                        perms.create_public_threads,
                        perms.send_messages_in_threads,
                        perms.read_message_history,
                    )
                ):
                    raise RuntimeError("Channel permission check failed")
            self.startup_phase("supervisor acceptance")
            if self.control:
                (self.control / "ready").touch(exist_ok=False)
                async with asyncio.timeout(30):
                    while not (self.control / "accepted").is_file():
                        await asyncio.sleep(0.1)
            self.startup_phase("queue recovery")
            manager.activate_inbox(self.release, self.previous if self.trial else self.release)
            self.held = await manager.recover(self.client)
            self.startup_phase("online")
            telemetry.online(manager)
            self.booted.set()
            if self.control:
                await self.report()

    async def _send(self, channel_id, body):
        from .discord_bot import private_parent, valid_thread

        channel = self.client.get_channel(channel_id) or await self.client.fetch_channel(channel_id)
        if not (private_parent(channel, self.config) or valid_thread(channel, self.config)):
            raise UserError("Maintenance channel unavailable.")
        await channel.send(
            body, allowed_mentions=discord.AllowedMentions.none(), suppress_embeds=True
        )

    async def report(self):
        if not self.control:
            return
        async with self.report_lock:
            await self._report()

    async def _report(self):
        notice = self.control / "notice.json"
        if not notice.exists():
            return
        data = json.loads(notice.read_text())
        cfg = self.config
        if (
            data.get("owner_id", cfg.owner_id) != cfg.owner_id
            or data.get("guild_id", cfg.guild_id) != cfg.guild_id
        ):
            return
        action = ACTIONS.get(data.get("action"), "Maintenance")
        status = {
            "success": "complete",
            "rollback": "failed · previous release restored",
            "failed": "skipped · kept the working release",
        }.get(data.get("outcome"), "finished")
        message = f"**Nightwire is back online** · {action} {status}.\nRunning `{self.release}`."
        if data.get("outcome") in ("failed", "rollback"):
            message += (
                " " + str(data.get("reason", "Check the supervisor logs before retrying."))[:240]
            )
        if self.held:
            message += (
                f"\n{len(self.held)} thread(s) need attention. Check /board inbox:True and /queue. "
                "Interrupted work was not replayed."
            )
        target = data.get("channel_id", cfg.channel_id)
        try:
            await self._send(target, message)
        except (discord.HTTPException, UserError):
            if target == cfg.channel_id:
                raise
            await self._send(cfg.channel_id, message)
        notice.unlink(missing_ok=True)

    def available(self):
        if not self.control:
            raise UserError(
                "Restart controls need the supervisor. Launch Nightwire with ./start once."
            )
        if not self.booted.is_set():
            raise UserError("Startup checks are still running. Try again shortly.")
        if self.action or self.committed:
            raise UserError("Maintenance already pending. Check /health.")

    def request(self, action, channel_id, *, force=False, acknowledged=None):
        if action not in ("restart", "local", "update", "rollback") or (
            force and action != "restart"
        ):
            raise UserError("Unsupported maintenance action.")
        if self.action == "restart" and force and not self.committed:
            # Escalate the existing drain, retaining its original notification destination.
            for task in list(self.manager.tasks.values()):
                if not task.cancelling():
                    task.cancel()
            return "Stopping active turns now. Interrupted work will not be replayed."
        self.available()
        if action == "rollback" and not self.previous:
            raise UserError("No previous healthy release to restore yet.")
        self.action = action
        self.requested_at = time.time()
        self.manager.begin_drain()
        self.task = asyncio.create_task(self._handoff(action, channel_id, force, acknowledged))
        count = len(self.manager.tasks)
        wait = f"Waiting for {count} active thread(s)." if count else "No active turns."
        if force:
            wait = "Stopping active turns. Interrupted work will not be replayed."
        return f"{ACTIONS[action]} requested. {wait} I’ll report back here after reconnecting."

    async def _handoff(self, action, channel_id, force, acknowledged):
        try:
            failed = await self.manager.quiesce(force=force)
            if acknowledged is not None:
                try:
                    await asyncio.wait_for(acknowledged.wait(), 5)
                except TimeoutError:
                    log.warning("Discord acknowledgement timed out")
            if failed and action in ("local", "update"):
                raise UserError(
                    "Update cancelled because a turn stopped or failed. Review /board before retrying."
                )
            count = self.manager.pending_count()
            detail = (
                "Testing the candidate before activation."
                if action in ("local", "update")
                else "Saved conversations will be available after startup."
            )
            await self._send(
                channel_id,
                f"**{ACTIONS[action]}** · {count} pending replies saved. "
                f"{detail} Wait for the online notice before sending more messages.",
            )
            request = dict(
                action=action,
                channel_id=channel_id,
                owner_id=self.config.owner_id,
                guild_id=self.config.guild_id,
            )
            tmp = self.control / "request.tmp"
            with tmp.open("w") as stream:
                json.dump(request, stream)
                stream.flush()
                os.fsync(stream.fileno())
            tmp.replace(self.control / "request.json")
        except Exception as exc:
            log.warning("Maintenance aborted (%s)", type(exc).__name__)
            self.action = None
            self.held = await self.manager.recover(self.client)
            reason = (
                str(exc)
                if isinstance(exc, UserError)
                else "Maintenance cancelled. Nightwire is still running."
            )
            try:
                await self._send(channel_id, reason)
            except (discord.HTTPException, UserError):
                log.warning("Maintenance notice could not be delivered")
            return
        if action in ("local", "update"):
            telemetry.record(self.manager, update_pending=self.requested_at)
        self.committed = True
        self.exit_code = MAINTENANCE_EXIT
        await self.client.close()
