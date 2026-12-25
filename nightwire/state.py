"""Per-thread preferences, activity history and the latest failed delivery."""

from pathlib import Path
from time import time

PERSONAS = {
    "default": "",
    "reviewer": "Review for correctness, regressions and missing tests. Cite files and lines. Do not edit.",
    "architect": "Propose an implementation plan, trade-offs and validation steps. Do not edit.",
    "debugger": "Reproduce the issue, isolate the root cause and verify a minimal fix.",
    "tester": "Focus on edge cases and regression coverage. Report which checks actually ran.",
    "performance": "Measure first. Identify bottlenecks and quantify the effect of any change.",
}


UNDELIVERED = "Completed · delivery unconfirmed · use /resend"


class UserError(Exception):
    """Safe to show in Discord."""


def notify_setting(prefs):
    # Legacy 0 is the default (completion only), 1 also covers failures and
    # decisions. NULL stores an explicit mute without changing the schema.
    return {0: None, 1: True, None: False}[prefs["notify"]]


class State:
    def initialize(self):
        self.db.executescript("""
        CREATE TABLE IF NOT EXISTS metrics (stamp REAL, name TEXT, value REAL);
        CREATE INDEX IF NOT EXISTS metrics_stamp ON metrics(stamp);
        CREATE TABLE IF NOT EXISTS prefs (
            tid TEXT PRIMARY KEY, model TEXT, effort TEXT, persona TEXT DEFAULT 'default',
            notify INTEGER DEFAULT 0, strategy TEXT DEFAULT 'solo');
        CREATE TABLE IF NOT EXISTS thread_keepalive (
            tid TEXT PRIMARY KEY, enabled INTEGER DEFAULT 1, next_due INTEGER DEFAULT 0);
        CREATE TABLE IF NOT EXISTS power_preferences (
            owner TEXT PRIMARY KEY, enabled INTEGER NOT NULL);
        CREATE TABLE IF NOT EXISTS codex_defaults (
            owner TEXT, guild TEXT, channel TEXT, mode TEXT NOT NULL,
            PRIMARY KEY(owner, guild, channel));
        CREATE TABLE IF NOT EXISTS codex_network (
            owner TEXT, guild TEXT, channel TEXT, PRIMARY KEY(owner, guild, channel));
        CREATE TABLE IF NOT EXISTS windows_access (
            owner TEXT, guild TEXT, channel TEXT, tid TEXT, enabled INTEGER NOT NULL,
            PRIMARY KEY(owner, guild, channel, tid));
        CREATE TABLE IF NOT EXISTS codex_full_host (
            owner TEXT, guild TEXT, channel TEXT, tid TEXT, enabled INTEGER NOT NULL,
            PRIMARY KEY(owner, guild, channel, tid));
        CREATE TABLE IF NOT EXISTS codex_modes (
            tid TEXT PRIMARY KEY, mode TEXT NOT NULL, explicit INTEGER NOT NULL);
        CREATE TABLE IF NOT EXISTS read_only_threads (tid TEXT PRIMARY KEY);
        CREATE TABLE IF NOT EXISTS interactive_threads (
            tid TEXT PRIMARY KEY);
        CREATE TABLE IF NOT EXISTS peers (
            tid TEXT PRIMARY KEY, session TEXT UNIQUE);
        CREATE TABLE IF NOT EXISTS undelivered (
            id INTEGER PRIMARY KEY AUTOINCREMENT, tid TEXT UNIQUE, heading TEXT, answer TEXT);
        CREATE TABLE IF NOT EXISTS activity (
            tid TEXT PRIMARY KEY, state TEXT, updated INTEGER);
        CREATE TABLE IF NOT EXISTS events (
            tid TEXT, outcome TEXT, stamp INTEGER);
        CREATE TABLE IF NOT EXISTS schedules (
            tid TEXT PRIMARY KEY, prompt TEXT, due INTEGER, period INTEGER, remaining INTEGER);
        CREATE TABLE IF NOT EXISTS usage_reports (
            owner TEXT, guild TEXT, channel TEXT, enabled INTEGER, next_due INTEGER,
            unavailable INTEGER DEFAULT 0, PRIMARY KEY(owner,guild,channel));
        CREATE TABLE IF NOT EXISTS api_grants (
            owner TEXT, guild TEXT, channel TEXT, cents INTEGER, recorded INTEGER,
            renews TEXT, PRIMARY KEY(owner,guild,channel));
        CREATE TABLE IF NOT EXISTS digest (
            owner TEXT PRIMARY KEY, hour INTEGER, last_day INTEGER);
        """)
        self.db.execute("""UPDATE activity SET state='Interrupted by restart'
            WHERE state IN ('Running','Needs input')""")
        self.db.execute("DELETE FROM events WHERE stamp < ?", (int(time()) - 30 * 86400,))

    def pending_delivery(self, tid):
        self._thread(tid)
        return self.db.execute("SELECT * FROM undelivered WHERE tid=?", (str(tid),)).fetchone()

    def acknowledge_delivery(self, tid, delivery_id):
        self._thread(tid)
        # A newer answer may have finished while Discord was accepting this resend.
        if self.db.execute(
            "DELETE FROM undelivered WHERE tid=? AND id=?", (str(tid), delivery_id)
        ).rowcount:
            self.db.execute(
                "UPDATE activity SET state='Done' WHERE tid=? AND state=?", (str(tid), UNDELIVERED)
            )

    def prefs(self, tid):
        self._thread(tid)
        self.db.execute("INSERT OR IGNORE INTO prefs(tid) VALUES (?)", (str(tid),))
        return self.db.execute("SELECT * FROM prefs WHERE tid=?", (str(tid),)).fetchone()

    def keepalive(self, tid, enabled=None):
        self._owned(tid)
        if enabled is not None:
            self.db.execute(
                """INSERT INTO thread_keepalive(tid,enabled) VALUES (?,?)
                   ON CONFLICT(tid) DO UPDATE SET enabled=excluded.enabled""",
                (str(tid), enabled),
            )
        row = self.db.execute(
            "SELECT enabled FROM thread_keepalive WHERE tid=?", (str(tid),)
        ).fetchone()
        return row is None or bool(row[0])

    def idle(self, tid):
        row = self._thread(tid)
        if tid in self.tasks or self.pending_count(tid):
            raise UserError("Wait for this turn or use /stop first.")
        return row

    def tune(self, tid, *, model=None, effort=None, persona=None, notify=None):
        from .runners import MODEL_ID, effort_levels

        row = self.idle(tid)
        old = self.prefs(tid)
        if model is not None and not MODEL_ID.fullmatch(model):
            raise UserError("Enter a model ID or default.")
        if effort not in (None, "default") and effort not in effort_levels(row["agent"]):
            raise UserError("Unsupported effort for this agent.")
        if persona is not None and persona not in PERSONAS:
            raise UserError("Unknown persona.")
        model = old["model"] if model is None else model
        effort = old["effort"] if effort is None else effort
        self.db.execute(
            "UPDATE prefs SET model=?, effort=?, persona=?, notify=? WHERE tid=?",
            (
                None if model == "default" else model,
                None if effort == "default" else effort,
                persona or old["persona"],
                old["notify"] if notify is None else (1 if notify else None),
                str(tid),
            ),
        )
        return self.settings(tid)

    def settings(self, tid):
        p = self.prefs(tid)
        pings = {None: "completion only", True: "on", False: "off"}[notify_setting(p)]
        return (
            f"{p['strategy']} · {p['model'] or 'default model'} · "
            f"{p['effort'] or 'default'} effort · {p['persona']} persona · "
            f"pings {pings}"
        )

    def record(self, tid, state):
        now = int(time())
        self.db.execute("INSERT OR REPLACE INTO activity VALUES (?,?,?)", (str(tid), state, now))
        if state in ("Done", "Stopped", "Failed"):
            self.db.execute("INSERT INTO events VALUES (?,?,?)", (str(tid), state, now))

    def board(self, *, inbox=False, since=None):
        rows = self.db.execute(
            """SELECT t.*,a.state,a.updated,s.due,s.remaining FROM threads t
            LEFT JOIN activity a ON a.tid=t.id LEFT JOIN schedules s ON s.tid=t.id
            WHERE t.owner=? ORDER BY CASE a.state WHEN 'Needs input' THEN 0 WHEN 'Running' THEN 1
            WHEN 'Queued' THEN 2 ELSE 3 END, a.updated DESC""",
            (str(self.config.owner_id),),
        )
        lines = []
        for r in rows:
            if inbox and r["state"] not in (
                "Needs input",
                "Failed",
                "Interrupted by restart",
                "Queue held",
                UNDELIVERED,
            ):
                continue
            if since is not None and (r["updated"] or 0) < since:
                continue
            age = f" <t:{r['updated']}:R>" if r["updated"] else ""
            due = f" · next <t:{r['due']}:R> ×{r['remaining']}" if r["due"] else ""
            lines.append(
                f"<#{r['id']}> · {r['agent']} / {Path(r['cwd']).name} · {r['state'] or 'Idle'}{age}{due}"
            )
        return lines

    def summary(self, now):
        since = now - 86400
        counts = dict(
            self.db.execute(
                """SELECT outcome, count(*) FROM events
            JOIN threads ON threads.id=events.tid WHERE owner=? AND stamp>=? GROUP BY outcome""",
                (str(self.config.owner_id), since),
            )
        )
        head = " · ".join(
            f"{counts.get(key, 0)} {key.lower()}" for key in ("Done", "Failed", "Stopped")
        )
        return "\n".join(["**Nightwire · past 24 hours**", head] + self.board(since=since)[:10])

    def schedule(self, tid, prompt, due, period, count):
        row = self.idle(tid)
        if row["writable"]:
            raise UserError("Schedules are limited to read-only threads.")
        if not prompt.strip() or period not in (0, 86400, 604800):
            raise UserError("Use a non-empty prompt and a supported interval.")
        if count < 1 or (period == 0 and count != 1):
            raise UserError("Choose a positive run count. A one-time job runs once.")
        self.db.execute(
            "INSERT OR REPLACE INTO schedules VALUES (?,?,?,?,?)",
            (str(tid), prompt, due, period, count),
        )
        return f"Next run <t:{due}:F> · {count} total. /unschedule cancels it."

    def unschedule(self, tid):
        self._thread(tid)
        changed = self.db.execute("DELETE FROM schedules WHERE tid=?", (str(tid),)).rowcount
        return "Schedule removed." if changed else "No schedule in this thread."

    def due(self, now):
        if self.draining:
            return
        jobs = self.db.execute(
            """SELECT s.* FROM schedules s JOIN threads t ON t.id=s.tid
             WHERE t.owner=? AND s.due<=?""",
            (str(self.config.owner_id), now),
        ).fetchall()
        for job in jobs:
            tid = int(job["tid"])
            try:
                row = self._thread(tid)
            except UserError:
                continue
            if tid in self.tasks or self.pending_count(tid) or row["writable"]:
                continue
            yield job

    def claim(self, job, now):
        if self.draining or self.pending_count(int(job["tid"])):
            return False
        # Consume before dispatch. Never replay a potentially expensive request on restart.
        args = (job["tid"], job["due"], job["prompt"], job["remaining"])
        where = " WHERE tid=? AND due=? AND prompt=? AND remaining=?"
        if job["remaining"] <= 1:
            return self.db.execute("DELETE FROM schedules" + where, args).rowcount
        period = job["period"]
        due = job["due"] + (1 + (now - job["due"]) // period) * period
        return self.db.execute(
            "UPDATE schedules SET due=?, remaining=remaining-1" + where, (due, *args)
        ).rowcount
