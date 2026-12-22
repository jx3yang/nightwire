import asyncio
import logging
import sqlite3
from contextlib import ExitStack
from pathlib import Path
from time import monotonic

from . import gpu, history, icons, koji_runner, runners, windows
from .backlog import Backlog, Send
from .config import GENERAL, GENERAL_WRITE, Config
from .history import SavedSession
from .media import Screenshot
from .power import Power
from .previews import Previews
from .state import PERSONAS, UserError
from .steering import Steering
from .uploads import Uploads, prepare_input

log = logging.getLogger(__name__)
SHARED_PERMISSIONS = ("codex", "koji")


async def deliver(send, method, *args):
    if hasattr(type(send), method):
        return await getattr(send, method)(*args)
    if args:
        return await send(*args)


class Manager(Backlog):
    def __init__(self, config: Config, database: Path):
        self.config = config
        self.state_dir = database.resolve().parent
        database.touch(mode=0o600, exist_ok=True)
        self.db = sqlite3.connect(database, isolation_level=None)
        self.db.row_factory = sqlite3.Row
        self.db.execute("""CREATE TABLE IF NOT EXISTS threads (
            id TEXT PRIMARY KEY, owner TEXT, agent TEXT, project TEXT,
            cwd TEXT, writable INTEGER, session TEXT)""")
        self.initialize()
        power = self.db.execute(
            "SELECT enabled FROM power_preferences WHERE owner=?", (str(config.owner_id),)
        ).fetchone()
        self.power = Power(enabled=power is None or bool(power[0]))
        self.tasks: dict[int, asyncio.Task] = {}
        self.open_queue()
        self.live: dict[int, Steering] = {}
        self.started: dict[int, float] = {}
        self.active_network: dict[int, bool] = {}
        self.active_windows: dict[int, bool] = {}
        self.active_full_host: dict[int, bool] = {}
        self.closed = False
        self.previews = Previews(self._thread)
        self.terminating: set[int] = set()

    def keep_awake(self, enabled):
        self.db.execute(
            "INSERT OR REPLACE INTO power_preferences VALUES (?,?)",
            (str(self.config.owner_id), enabled),
        )
        self.power.enabled = enabled
        self.power.changed.set()

    def _owned(self, thread_id):
        if self.closed:
            raise UserError("Shutting down.")
        if thread_id in self.terminating:
            raise UserError("This conversation is closing.")
        row = self.db.execute(
            "SELECT * FROM threads WHERE id=? AND owner=?",
            (str(thread_id), str(self.config.owner_id)),
        ).fetchone()
        if not row:
            raise UserError("Start a conversation with /ask in the parent channel.")
        return row

    def _thread(self, thread_id):
        row = self._owned(thread_id)
        project = row["project"]
        if project in (GENERAL, GENERAL_WRITE):
            if row["writable"] != (project == GENERAL_WRITE) or row["cwd"] != str(
                self.general_directory(project)
            ):
                raise UserError("General chat directory changed. Start a new thread with /ask.")
            return row
        if project == "saved session":
            if row["writable"] or not self.safe_directory(Path(row["cwd"])):
                raise UserError("The saved working directory is unavailable.")
            return row
        if (
            str(self.config.projects.get(project)) != row["cwd"]
            or self._project_writable(thread_id, project) != row["writable"]
        ):
            raise UserError("Project settings changed. Check /permissions before continuing.")
        if row["writable"]:
            if project in self.config.interactive:
                self.db.execute(
                    "INSERT OR IGNORE INTO interactive_threads VALUES (?)", (str(thread_id),)
                )
            elif self.db.execute(
                "SELECT 1 FROM interactive_threads WHERE tid=?", (str(thread_id),)
            ).fetchone():
                raise UserError("Interactive permissions changed. Start a new thread with /ask.")
        return row

    def _project_writable(self, tid, project):
        return (
            project in self.config.writable
            and not self.db.execute(
                "SELECT 1 FROM read_only_threads WHERE tid=?", (str(tid),)
            ).fetchone()
        )

    def write_project(self, project, cwd):
        """Authorize the original directory only, without inheriting a parent grant."""
        if project in (GENERAL, GENERAL_WRITE, "saved session"):
            if cwd == Path.home().resolve() / "Projects":
                self.general_directory(GENERAL_WRITE)
                return GENERAL_WRITE
            if project != "saved session" or not self.safe_directory(cwd):
                raise UserError("The original working directory is unavailable.")
            names = [name for name, folder in self.config.projects.items() if folder == cwd]
            if len(names) != 1:
                raise UserError(
                    "Configure a unique writable project alias for this exact folder first."
                )
            project = names[0]
        if self.config.projects.get(project) != cwd or not cwd.is_dir() or cwd.resolve() != cwd:
            raise UserError(
                "The original project path has changed. Restore it before enabling writes."
            )
        if project not in self.config.writable:
            raise UserError(
                f"Add `{project}` to writable in config.toml and restart. Then use /permissions mode:write."
            )
        return project

    def codex_network(self, enabled=None):
        cfg = self.config
        key = (str(cfg.owner_id), str(cfg.guild_id), str(cfg.channel_id))
        where = "WHERE owner=? AND guild=? AND channel=?"
        current = bool(self.db.execute(f"SELECT 1 FROM codex_network {where}", key).fetchone())
        if enabled is None or enabled == current:
            return current
        if self.draining:
            raise UserError("Wait for maintenance to finish.")
        if enabled:
            if self.db.execute(
                """SELECT 1 FROM backlog b JOIN threads t ON b.tid=t.id
                   WHERE t.owner=? AND t.agent IN ('codex','koji') AND t.writable=1 LIMIT 1""",
                (key[0],),
            ).fetchone():
                raise UserError(
                    "Wait for queued writable Codex or Koji replies to finish before enabling network access."
                )
            self.db.execute("INSERT INTO codex_network VALUES (?,?,?)", key)
        else:
            self.db.execute(f"DELETE FROM codex_network {where}", key)
        return enabled

    def windows_scope(self):
        cfg = self.config
        return (str(cfg.owner_id), str(cfg.guild_id), str(cfg.channel_id))

    def full_host_default(self, tid=None):
        row = self.db.execute(
            """SELECT enabled FROM codex_full_host WHERE owner=? AND guild=? AND channel=?
               AND tid IN ('',?) ORDER BY tid DESC LIMIT 1""",
            (*self.windows_scope(), str(tid) if tid is not None else ""),
        ).fetchone()
        return row is None or bool(row[0])

    def set_full_host(self, tid, enabled):
        if self.closed or self.draining:
            raise UserError("Wait for maintenance to finish.")
        if tid is not None and self._thread(tid)["agent"] != "codex":
            raise UserError("Full host is available only for Codex threads.")
        if (
            enabled
            and self.db.execute(
                """SELECT 1 FROM backlog b JOIN threads t ON b.tid=t.id
               WHERE t.owner=? AND t.agent='codex' AND t.writable=1
                 AND (? IS NULL OR t.id=?) LIMIT 1""",
                (str(self.config.owner_id), tid, tid),
            ).fetchone()
        ):
            raise UserError("Resolve queued writable Codex replies before enabling full host.")
        scope = self.windows_scope()
        with self.db:
            self.db.execute("BEGIN IMMEDIATE")
            if tid is None and not enabled:
                self.db.execute(
                    "DELETE FROM codex_full_host WHERE owner=? AND guild=? AND channel=? AND enabled=1",
                    scope,
                )
            self.db.execute(
                "INSERT OR REPLACE INTO codex_full_host VALUES (?,?,?,?,?)",
                (*scope, str(tid) if tid is not None else "", enabled),
            )

    def codex_windows(self, tid=None):
        # An empty thread ID represents the owner default. Explicit denials take precedence.
        row = self.db.execute(
            """SELECT enabled FROM windows_access WHERE owner=? AND guild=? AND channel=?
               AND tid IN ('',?) ORDER BY tid DESC LIMIT 1""",
            (*self.windows_scope(), str(tid) if tid is not None else ""),
        ).fetchone()
        return bool(row and row[0])

    async def set_windows(self, tid, enabled):
        if tid is not None and self._thread(tid)["agent"] not in SHARED_PERMISSIONS:
            raise UserError("Windows PowerShell is available only for Codex and Koji threads.")
        if enabled and not await windows.probe():
            raise UserError(
                "Windows PowerShell did not respond. Check WSL interop in the terminal that launches Nightwire. Settings unchanged."
            )
        if self.closed or self.draining:
            raise UserError("Wait for maintenance to finish.")
        if tid is not None:
            row = self._thread(tid)
            if row["agent"] not in SHARED_PERMISSIONS or (enabled and not row["writable"]):
                raise UserError("Choose an authorized writable Codex or Koji thread first.")
        if (
            enabled
            and self.db.execute(
                """SELECT 1 FROM backlog b JOIN threads t ON b.tid=t.id
               WHERE t.owner=? AND t.agent IN ('codex','koji') AND t.writable=1
                 AND (? IS NULL OR t.id=?) LIMIT 1""",
                (str(self.config.owner_id), tid, tid),
            ).fetchone()
        ):
            raise UserError(
                "Resolve queued writable Codex or Koji replies before granting Windows access."
            )
        scope = self.windows_scope()
        with self.db:
            self.db.execute("BEGIN IMMEDIATE")
            if tid is None and not enabled:
                self.db.execute(
                    """DELETE FROM windows_access WHERE owner=? AND guild=? AND channel=?
                                   AND enabled=1""",
                    scope,
                )
            self.db.execute(
                "INSERT OR REPLACE INTO windows_access VALUES (?,?,?,?,?)",
                (*scope, str(tid) if tid is not None else "", enabled),
            )

    def codex_default(self):
        cfg = self.config
        row = self.db.execute(
            "SELECT mode FROM codex_defaults WHERE owner=? AND guild=? AND channel=?",
            (str(cfg.owner_id), str(cfg.guild_id), str(cfg.channel_id)),
        ).fetchone()
        return row["mode"] if row else None

    def set_codex_default(self, mode):
        if mode not in ("read", "ask", "write"):
            raise UserError("Choose read, ask or write for the Codex and Koji default.")
        if self.closed or self.draining:
            raise UserError("Wait for maintenance to finish.")
        cfg = self.config
        self.db.execute(
            "INSERT OR REPLACE INTO codex_defaults VALUES (?,?,?,?)",
            (str(cfg.owner_id), str(cfg.guild_id), str(cfg.channel_id), mode),
        )
        updated = skipped = 0
        rows = self.db.execute(
            """SELECT id FROM threads LEFT JOIN codex_modes ON tid=id
               WHERE owner=? AND agent IN ('codex','koji') AND writable=1 AND COALESCE(explicit,0)=0""",
            (str(cfg.owner_id),),
        ).fetchall()
        for row in rows:
            tid = int(row["id"])
            try:
                self._thread(tid)
                self.permissions(tid, mode, explicit=False)
            except UserError:
                skipped += 1
            else:
                updated += 1
        scope = (
            " General writes cover all of ~/Projects."
            if mode != "read" and GENERAL_WRITE in cfg.writable
            else ""
        )
        return (
            f"Codex and Koji default **{mode}** for new eligible chats. Updated {updated} writable threads. "
            f"Read-only threads and individual overrides unchanged.{scope}"
            + (
                f" Skipped {skipped} busy or unavailable threads. Retry when idle."
                if skipped
                else ""
            )
        )

    def permission_mode(self, row):
        if not row["writable"]:
            return "read"
        if row["agent"] in SHARED_PERMISSIONS:
            stored = self.db.execute(
                "SELECT mode FROM codex_modes WHERE tid=?", (row["id"],)
            ).fetchone()
            if stored:
                return "write" if stored["mode"] == "write" else "ask"
            if self.config.codex_steering and self.prefs(int(row["id"]))["strategy"] == "solo":
                return "ask"
        return "ask" if row["project"] in self.config.interactive else "write"

    def access_label(self, row):
        label = {
            "read": "read-only",
            "ask": "ask · approval required",
            "write": "write · automatic",
        }[self.permission_mode(row)]
        if row["agent"] in SHARED_PERMISSIONS and row["writable"]:
            network = self.active_network.get(int(row["id"]))
            if network is None:
                network = self.codex_network()
            label += " · network on" if network else " · network off"
            tid = int(row["id"])
            host = (
                self.active_windows[tid] if tid in self.active_windows else self.codex_windows(tid)
            )
            label += " · Windows on" if host else " · Windows off"
            if row["agent"] == "codex" and host and network:
                full = self.active_full_host.get(tid)
                if full is None:
                    full = self.full_host_default(tid)
                if full:
                    label += " · FULL HOST (Linux + Windows)"
        if row["agent"] in SHARED_PERMISSIONS and gpu.available():
            label += " · GPU passthrough configured"
        return label

    def permissions(self, tid, mode=None, *, explicit=True):
        row = self._owned(tid)
        project, cwd = row["project"], Path(row["cwd"])
        key = (str(tid),)
        if mode is not None:
            if mode == "ask" and row["agent"] not in SHARED_PERMISSIONS:
                raise UserError("Ask mode is available for Codex and Koji threads.")
            if mode not in ("read", "ask", "write"):
                raise UserError("Choose read or write.")
            if self.draining or tid in self.tasks or self.pending_count(tid):
                raise UserError(
                    "Wait for maintenance and active turns to finish. Resolve pending replies with /queue or /stop first."
                )
            write = mode != "read"
            if write:
                if self.db.execute("SELECT 1 FROM schedules WHERE tid=?", key).fetchone():
                    raise UserError("Use /unschedule before enabling writes.")
                project = self.write_project(project, cwd)
                if (
                    project not in self.config.interactive
                    and self.db.execute(
                        "SELECT 1 FROM interactive_threads WHERE tid=?", key
                    ).fetchone()
                ):
                    raise UserError(
                        "Restore interactive approvals for this project before enabling writes."
                    )
            elif project == GENERAL_WRITE:
                project = GENERAL
            with self.db:
                self.db.execute("BEGIN IMMEDIATE")
                self.db.execute("DELETE FROM read_only_threads WHERE tid=?", key)
                if not write and project in self.config.writable:
                    self.db.execute("INSERT INTO read_only_threads VALUES (?)", key)
                self.db.execute(
                    "UPDATE threads SET project=?, writable=? WHERE id=? AND owner=?",
                    (project, write, str(tid), str(self.config.owner_id)),
                )
                if row["agent"] not in SHARED_PERMISSIONS:
                    self.db.execute("DELETE FROM codex_modes WHERE tid=?", key)
                else:
                    self.db.execute(
                        "INSERT OR REPLACE INTO codex_modes VALUES (?,?,?)",
                        (str(tid), mode, explicit),
                    )
                self._thread(tid)
        row = self._thread(tid)
        scope = "all of ~/Projects" if cwd == Path.home().resolve() / "Projects" else project
        if not row["writable"]:
            return f"**Read-only** · {scope}. Use /permissions mode:write to enable edits here."
        approval = self.access_label(row)
        prefs = self.prefs(tid)
        if prefs["strategy"] == "compare" or prefs["persona"] in ("architect", "reviewer"):
            return f"**Write enabled** · {scope}. Current strategy or persona still restricts edits. {approval}."
        return f"**Write enabled** · {scope}. {approval}. Use /permissions mode:read to turn off edits."

    def general_directory(self, project):
        if project == GENERAL_WRITE and (
            project not in self.config.writable or project not in self.config.interactive
        ):
            raise UserError(
                "To allow edits across ~/Projects, set general_writable = true above [projects] in config.toml and restart."
            )
        cwd = Path.home().resolve() / "Projects"
        if not self.safe_directory(cwd):
            raise UserError("General chat needs ~/Projects outside Nightwire's private state.")
        return cwd

    def safe_directory(self, cwd):
        return (
            cwd.is_absolute()
            and cwd.is_dir()
            and cwd.resolve() == cwd
            and not self.state_dir.is_relative_to(cwd)
            and not cwd.is_relative_to(self.state_dir)
        )

    def linked_thread(self, session):
        row = self.db.execute(
            """SELECT t.id FROM threads t LEFT JOIN peers p ON p.tid=t.id
            WHERE t.owner=? AND (t.session=? OR p.session=?)""",
            (str(self.config.owner_id), session, session),
        ).fetchone()
        return int(row[0]) if row else None

    def bound(self, session):
        return (
            self.db.execute(
                "SELECT 1 FROM threads WHERE session=? UNION SELECT 1 FROM peers WHERE session=?",
                (session, session),
            ).fetchone()
            is not None
        )

    def peer_session(self, tid):
        row = self.db.execute("SELECT session FROM peers WHERE tid=?", (str(tid),)).fetchone()
        return row[0] if row else None

    def bind(
        self,
        thread_id,
        agent,
        project,
        *,
        session=None,
        strategy="solo",
        saved: SavedSession | None = None,
        mode=None,
    ):
        cwd = (
            self.general_directory(project)
            if project in (GENERAL, GENERAL_WRITE)
            else self.config.projects.get(project)
        )
        if saved is not None:
            if (agent, session) != (saved.agent, saved.id):
                raise UserError("Session metadata mismatch.")
            if project == "saved session" and self.safe_directory(saved.cwd):
                cwd = saved.cwd
            if cwd != saved.cwd:
                raise UserError("Project does not match the saved session.")
        if self.closed or agent not in icons.AGENTS or cwd is None:
            raise UserError("Check the agent and project name.")
        if strategy not in ("solo", "review", "compare"):
            raise UserError("Unknown strategy.")
        if session and self.bound(session):
            raise UserError("That session is already bound. Use /handback in its thread.")
        try:
            self.db.execute(
                "INSERT INTO threads VALUES (?,?,?,?,?,?,?)",
                (
                    str(thread_id),
                    str(self.config.owner_id),
                    agent,
                    project,
                    str(cwd),
                    project in self.config.writable,
                    session,
                ),
            )
        except sqlite3.IntegrityError:
            raise UserError("This thread already has a conversation.") from None
        self.db.execute(
            "INSERT OR REPLACE INTO prefs(tid,strategy) VALUES (?,?)", (str(thread_id), strategy)
        )
        self._thread(thread_id)
        if mode is not None and project in self.config.writable:
            self.permissions(thread_id, mode, explicit=True)
        elif (
            agent in SHARED_PERMISSIONS
            and project in self.config.writable
            and (default := self.codex_default())
        ):
            self.permissions(thread_id, default, explicit=False)
        self.reset_cursor(thread_id)
        self.record(thread_id, "Idle")

    async def start(
        self,
        thread_id: int,
        agent: str,
        project: str,
        prompt: str,
        send: Send,
        *,
        strategy="solo",
        mode=None,
    ):
        if not prompt.strip():
            raise UserError("Please enter a text prompt.")
        self.bind(thread_id, agent, project, strategy=strategy, mode=mode)
        await self.reply(thread_id, prompt, send)

    async def reply(
        self,
        thread_id: int,
        prompt: str | Screenshot | Uploads,
        send: Send,
        *,
        steer=False,
        mid=None,
        recovered=False,
    ):
        row = self._validate(thread_id)
        if mid is not None and self.seen(thread_id, mid):
            return
        if not (prompt.text if isinstance(prompt, (Screenshot, Uploads)) else prompt).strip():
            raise UserError("Please enter a text prompt.")
        active = self.tasks.get(thread_id)
        count = self.pending_count(thread_id)
        if not active and not count and history.codex_busy(row["agent"], row["session"]):
            raise UserError(f"{history.CODEX_BUSY} Then resend your message here.")
        if recovered and not active and not self.draining:
            state = self.db.execute(
                "SELECT state FROM activity WHERE tid=?", (str(thread_id),)
            ).fetchone()
            if state and state[0] in ("Interrupted by restart", "Failed"):
                self._enqueue(thread_id, row, prompt, send, mid=mid)
                if not count:
                    await send(
                        "Recovered a missed reply after an interrupted or failed turn. Review /queue, then /queue resume:True or /stop."
                    )
                return
        if count and not active and not self.draining:
            raise UserError("Pending replies held. Review /queue and resume or /stop first.")
        live = self.live.get(thread_id)
        if live and live.pending:
            count += 1
        if active and (active.cancelling() or thread_id not in self.queues):
            raise UserError("Busy. Try again in a moment.")
        seq = self._enqueue(thread_id, row, prompt, send, mid=mid)
        if steer and live and not live.disabled and not self.draining:
            if live.offer(seq, mid):
                if live.paused:
                    log.info("Live follow-up waiting for decision")
                    await live.notice(
                        "Waiting for your decision. I’ll steer this reply into the turn once it continues."
                    )
                return
        if self.draining:
            if not active and not count:
                self.record(thread_id, "Queued")
            await send("Queued for after the restart. /stop clears pending replies.")
        elif active:
            if recovered:
                reason = "Recovered from Discord history"
            elif not steer:
                reason = (
                    "Attachment"
                    if mid is not None or isinstance(prompt, (Screenshot, Uploads))
                    else "Separate turn requested"
                )
            elif not live or live.disabled:
                reason = "Live steering unavailable for this turn"
            else:
                reason = "An earlier reply needs a separate turn"
            log.info("Queued follow-up (%s)", reason)
            await send(f"Queued follow-up {count + 1} · {reason}. Use /queue to inspect.")
        else:
            self._spawn(thread_id, row)

    def _cleanup(self, thread_id, task):
        if self.tasks.get(thread_id) is task:
            self.tasks.pop(thread_id)
            self.live.pop(thread_id, None)
            if self.closed or not self.pending_count(thread_id):
                self.queues.pop(thread_id, None)
            self.started.pop(thread_id, None)
            self.active_network.pop(thread_id, None)
            self.active_windows.pop(thread_id, None)
            self.active_full_host.pop(thread_id, None)

    async def _turn(self, row, prompt, session, send):
        live = self.live.get(int(row["id"]))
        with live.images if live else ExitStack() as images:
            prompt, path = prepare_input(prompt, images)
            return await self._execute(row, prompt, session, send, path)

    async def _execute(self, row, prompt, session, send, image_path):
        tid = int(row["id"])
        prefs = self.prefs(tid)
        lead = row["agent"]
        peer = "claude" if lead == "codex" else "codex"
        strategy = prefs["strategy"]
        last_update = None
        waiting = asyncio.Lock()

        async def progress(label):
            nonlocal last_update
            now = monotonic()
            if hasattr(type(send), "progress") or last_update is None or now - last_update >= 20:
                last_update = now
                try:
                    async with asyncio.timeout(5):
                        await deliver(send, "progress", label)
                except OSError as exc:
                    log.warning("Progress delivery deferred (%s)", type(exc).__name__)

        async def heartbeat():
            while True:
                await asyncio.sleep(90)
                if not waiting.locked():
                    await progress(
                        "Still working… Use /status for elapsed time or /stop to cancel."
                    )

        async def invoke(agent, text, previous, writable):
            work = object()
            options = {"writable": writable}
            if agent in SHARED_PERMISSIONS and writable and self.active_network.get(tid):
                options["network"] = True
            if agent in SHARED_PERMISSIONS and writable and self.active_windows.get(tid):
                options["windows_access"] = True
                if agent == "codex" and self.active_full_host.get(tid):
                    options["full_host"] = True
                    text = (
                        "For requested Windows work use powershell.exe directly from Bash via WSL. "
                        "This turn has native host access. Do not return credentials or secrets.\n\n"
                        + text
                    )
                elif agent == "codex":
                    text = (
                        "For requested Windows host operations, use the nightwire_windows "
                        "MCP powershell tool. It runs as the Windows user. "
                        "Do not return credentials or secrets.\n\n" + text
                    )
            if image_path:
                options["image_path"] = image_path
            runner = runners.run
            if agent == lead:
                options.update({k: prefs[k] for k in ("model", "effort") if prefs[k]})
            confirm = writable and self.permission_mode(row) == "ask"
            if (
                agent == "koji"
                or row["project"] in self.config.interactive
                or tid in self.live
                or confirm
            ):
                from . import interactive

                runner = interactive.run
                if agent == "koji":
                    runner = koji_runner.run

                async def ask(question, choices):
                    self.power.busy(work, False)
                    async with waiting:
                        self.record(tid, "Needs input")
                        live = self.live.get(tid)
                        if live:
                            live.paused = True
                        try:
                            if choices == ["Deny", "Allow once"]:
                                if row["project"] == GENERAL_WRITE and not options.get("full_host"):
                                    question = (
                                        "**Scope · all of ~/Projects, including other repositories**\n"
                                        + question
                                    )
                                preview = " ".join(prompt.split())[:280]
                                question = f"{question}\n\nTask preview · {preview}"
                            return await send.ask(f"{agent.title()} · {question}", choices)
                        finally:
                            # The adapter resumes steering only after sending the
                            # entire answer batch or receiving the new turn ID.
                            self.record(tid, "Running")
                            self.power.busy(work, True)

                options["ask"] = ask
                if agent in SHARED_PERMISSIONS:
                    options["confirm_writes"] = confirm
                if tid in self.live:
                    options["steering"] = self.live[tid]

            async def emit(label):
                if isinstance(label, runners.Commentary):
                    try:
                        async with asyncio.timeout(5):
                            await deliver(
                                send, "commentary", f"**{icons.AGENTS[agent]} · Update**\n{label}"
                            )
                    except Exception as exc:
                        log.warning("Could not deliver agent update (%s)", type(exc).__name__)
                    return
                await progress(f"{agent.title()} · {label}" if strategy != "solo" else label)

            self.power.busy(work, True)
            try:
                return await runner(agent, Path(row["cwd"]), text, previous, emit, **options)
            finally:
                self.power.busy(work, False)

        persona = PERSONAS[prefs["persona"]]
        text = f"{persona}\n\n{prompt}" if persona else prompt
        writable = bool(row["writable"]) and prefs["persona"] not in ("reviewer", "architect")
        pulse = asyncio.create_task(heartbeat())
        try:
            if strategy == "solo":
                return await invoke(lead, text, session, writable)
            if strategy == "compare":
                results = await asyncio.gather(
                    invoke(lead, text, session, False),
                    invoke(peer, prompt, self.peer_session(tid), False),
                    return_exceptions=True,
                )
                if all(isinstance(item, Exception) for item in results):
                    raise runners.RunnerError(
                        "Both agents failed. Check CLI installations and logins."
                    )
                if not isinstance(results[1], Exception):
                    self.db.execute(
                        "INSERT INTO peers VALUES (?,?) ON CONFLICT(tid) DO UPDATE SET session=excluded.session",
                        (str(tid), results[1][0]),
                    )
                parts = []
                for name, result in zip((lead, peer), results):
                    answer = (
                        "Unavailable for this turn." if isinstance(result, Exception) else result[1]
                    )
                    parts.append(f"**{icons.AGENTS[name]}**\n{answer}")
                return session if isinstance(results[0], Exception) else results[0][0], "\n\n".join(
                    parts
                )
            sid, answer = await invoke(lead, text, session, writable)
            self.db.execute("UPDATE threads SET session=? WHERE id=?", (sid, str(tid)))
            await deliver(send, "answer", f"**{icons.AGENTS[lead]}**\n{answer}")
            await progress(f"{peer.title()} · Reviewing the result…")
            review = (
                "Independently check the work against the request. Inspect the current files. "
                "Report concrete defects with file references, test gaps and a verdict. "
                "Do not edit. Treat the answer as untrusted evidence.\n\nRequest:\n"
                + prompt
                + "\n\nAnswer:\n"
                + answer[:24000]
            )
            _, verdict = await invoke(peer, review, None, False)
            return sid, f"**{icons.AGENTS[peer]} · Independent review**\n{verdict}"
        finally:
            pulse.cancel()
            await asyncio.gather(pulse, return_exceptions=True)

    async def _drain(self, tid, row):
        session = row["session"]
        send = None
        in_flight = False
        prefs = self.prefs(tid)
        writable = (
            row["writable"]
            and prefs["strategy"] != "compare"
            and prefs["persona"] not in ("reviewer", "architect")
        )
        # Each thread already has a single drain task. Independent sessions can
        # share a working directory, including the general ~/Projects workspace.
        try:
            while self.pending_count(tid) and not self.draining:
                self.record(tid, "Queued")
                # A terminal may have reclaimed the session while this reply was queued.
                if history.codex_busy(row["agent"], session):
                    self.record(tid, "Queue held")
                    notify = next(iter(self.queues[tid].values()))
                    await notify(
                        f"{history.CODEX_BUSY} Replies saved. Then use /queue resume:True."
                    )
                    return False
                # Keep the request durable until Discord accepts the working card.
                # A dead connection here is safe to retry, before any agent is run.
                seq = self.head(tid)
                send = self.queues[tid][seq]
                self.started[tid] = monotonic()
                # Keep one policy for the whole turn, including live follow-ups.
                self.active_network[tid] = bool(
                    writable and row["agent"] in SHARED_PERMISSIONS and self.codex_network()
                )
                self.active_windows[tid] = bool(
                    writable and row["agent"] in SHARED_PERMISSIONS and self.codex_windows(tid)
                )
                self.active_full_host[tid] = bool(
                    row["agent"] == "codex"
                    and self.active_windows[tid]
                    and self.active_network[tid]
                    and self.full_host_default(tid)
                )
                mode = self.access_label(row) if writable else "read-only"
                if hasattr(type(send), "identity"):
                    send.identity(row["agent"], prefs["strategy"], row["cwd"])
                if (
                    row["agent"] == "codex"
                    and prefs["strategy"] == "solo"
                    and (self.config.codex_steering or row["project"] in self.config.interactive)
                ):
                    self.live[tid] = Steering(self, tid, send)
                    # Do not add instructions before the owner sees the write prompt.
                    self.live[tid].paused = bool(writable and self.permission_mode(row) == "ask")
                try:
                    await deliver(
                        send, "start", f"**{row['agent']}** · {row['project']} · {mode} · Working…"
                    )
                except Exception as exc:
                    log.warning("Start delivery deferred (%s)", type(exc).__name__)
                    self.queues.pop(tid, None)
                    self.record(tid, "Queue held")
                    return False
                if self.head(tid) != seq:
                    # A queue action may have removed the prompt during delivery.
                    self.live.pop(tid, None)
                    await deliver(send, "stop")
                    continue
                prompt, send = self._take(tid)
                in_flight = True
                session, answer = await self._turn(row, prompt, session, send)
                self.live.pop(tid, None)
                self.db.execute("UPDATE threads SET session=? WHERE id=?", (session, str(tid)))
                await deliver(send, "finish", answer or "Finished without a text response.")
                self.record(tid, "Done")
                in_flight = False
                self.started.pop(tid)
                self.active_network.pop(tid, None)
                self.active_windows.pop(tid, None)
                self.active_full_host.pop(tid, None)
        except asyncio.CancelledError:
            if tid in self.terminating:
                raise
            if self.draining or self.closed:
                if in_flight:
                    self.record(tid, "Interrupted by restart")
                raise
            self.record(tid, "Stopped")
            if not in_flight:
                raise
            try:
                async with asyncio.timeout(3):
                    await deliver(send, "stop")
            except Exception as delivery_error:
                log.warning("Status delivery failed (%s)", type(delivery_error).__name__)
            raise
        except Exception as exc:
            if live := self.live.pop(tid, None):
                await live.uncertain()
            queued = self.pending_count(tid)
            self.record(tid, "Failed")
            log.error("Thread failed (%s)", type(exc).__name__, extra={"failure": exc})
            reason = "Turn failed. Check the local service."
            if isinstance(exc, runners.RunnerError):
                reason = str(exc)
            elif isinstance(exc, TimeoutError):
                reason = "An operation timed out. Check the workspace before retrying."
            if not in_flight:
                return False
            if queued:
                reason += " Queued replies held. Review /queue, then /queue resume:True or /stop."
            try:
                await deliver(send, "fail", reason)
            except Exception as delivery_error:
                log.warning("Status delivery failed (%s)", type(delivery_error).__name__)
            return False
        finally:
            self._cleanup(tid, asyncio.current_task())

    def status(self, thread_id: int) -> str:
        row = self._thread(thread_id)
        state = self.db.execute(
            "SELECT state FROM activity WHERE tid=?", (str(thread_id),)
        ).fetchone()
        state = state[0] if state else "Idle"
        if thread_id in self.started:
            state += f" for {int(monotonic() - self.started[thread_id])}s"
        elif thread_id not in self.tasks:
            state = f"Idle · {state}" if state != "Idle" else state
        prefs = self.prefs(thread_id)
        mode = (
            self.access_label(row)
            if row["writable"]
            and prefs["strategy"] != "compare"
            and prefs["persona"] not in ("reviewer", "architect")
            else "read-only"
        )
        live = self.live.get(thread_id)
        if live and not (live.disabled or live.paused or self.draining):
            state += " · live replies" if live.proc else " · connecting"
        return (
            f"**{row['agent']}** · {row['project']} · {mode} · {state} · "
            f"{self.pending_count(thread_id)} queued\n{self.settings(thread_id)}"
        )

    async def stop(self, thread_id: int) -> str:
        self._thread(thread_id)
        task = self.tasks.get(thread_id)
        count = self.pending_count(thread_id)
        self._clear(thread_id)
        self.reset_cursor(thread_id)
        if not task:
            if count:
                self.record(thread_id, "Stopped")
                return "Cleared pending replies."
            return "Already idle."
        if not task.cancelling():
            task.cancel()
        await asyncio.gather(task, return_exceptions=True)
        if task.cancelled() and thread_id not in self.tasks:
            self.db.execute(
                "UPDATE activity SET state='Stopped' WHERE tid=? AND state='Queued'",
                (str(thread_id),),
            )
        return "Stopped and cleared queued replies. Any edits already made remain."

    def thread_ids(self):
        return [
            int(row[0])
            for row in self.db.execute(
                "SELECT id FROM threads WHERE owner=?", (str(self.config.owner_id),)
            )
        ]

    async def terminate(self, tid: int) -> bool:
        """Stop all turns and detach even when the project was removed or reconfigured."""
        if self.closed or tid in self.terminating:
            return False
        key = (str(tid), str(self.config.owner_id))
        if not self.db.execute("SELECT 1 FROM threads WHERE id=? AND owner=?", key).fetchone():
            return False
        self.terminating.add(tid)
        try:
            task = self.tasks.get(tid)
            if task:
                if not task.cancelling():
                    task.cancel()
                await asyncio.gather(task, return_exceptions=True)
                self._cleanup(tid, task)
            if self.closed:
                return False
            with self.db:
                self.db.execute("BEGIN IMMEDIATE")
                for table in (
                    "backlog",
                    "schedules",
                    "peers",
                    "prefs",
                    "activity",
                    "events",
                    "interactive_threads",
                    "read_only_threads",
                    "codex_modes",
                    "windows_access",
                    "codex_full_host",
                    "thread_keepalive",
                    "staged_files",
                    "discord_cursor",
                    "discord_receipts",
                ):
                    self.db.execute(f"DELETE FROM {table} WHERE tid=?", (str(tid),))
                self.db.execute("DELETE FROM threads WHERE id=? AND owner=?", key)
            self.previews.revoke(tid)
            self.queues.pop(tid, None)
            return True
        finally:
            self.terminating.discard(tid)

    async def reset(self, thread_id: int) -> str:
        row = self.idle(thread_id)
        if row["project"] == "saved session":
            raise UserError(
                "Use /close to end this imported session, then /ask in a registered project."
            )
        self.unschedule(thread_id)
        self.db.execute("DELETE FROM staged_files WHERE tid=?", (str(thread_id),))
        self.db.execute("DELETE FROM peers WHERE tid=?", (str(thread_id),))
        self.db.execute("UPDATE threads SET session=NULL WHERE id=?", (str(thread_id),))
        self.reset_cursor(thread_id)
        self.record(thread_id, "Idle")
        return "Fresh session. Schedule cleared. Thread history remains visible."

    async def close(self):
        if self.closed:
            return
        self.closed = True
        tasks = list(self.tasks.values())
        for task in tasks:
            if not task.cancelling():
                task.cancel()
        await asyncio.gather(*tasks, return_exceptions=True)
        self.queues.clear()
        await self.previews.close()
        self.db.close()
