"""Local context snapshots and Codex account windows. No model turns or raw log output."""

import asyncio
import json
import os
import re
from datetime import datetime
from pathlib import Path
from time import time

from . import credits, history, runners
from .interactive import _send
from .state import UserError


def _count(value):
    return type(value) is int and 0 <= value < 2**63


def _bar(percent):
    filled = min(10, max(0, round(percent / 10)))
    return "`" + "█" * filled + "░" * (10 - filled) + "`"


def _stamp(value):
    try:
        stamp = datetime.fromisoformat(value)
        if stamp.tzinfo:
            return f" · <t:{int(stamp.timestamp())}:R>"
    except (ValueError, TypeError, OverflowError, OSError):
        pass
    return ""


def _snapshot(path, agent):
    # Bound disk I/O even on multi-day rollouts and ignore incomplete records.
    with path.open("rb") as stream:
        offset = max(0, stream.seek(0, 2) - 2**21)
        stream.seek(offset)
        if offset:
            stream.readline(2**21)
        lines = stream.read(2**21).splitlines()
    model = None
    snapshot = None
    for line in reversed(lines):
        if len(line) > 131072:
            continue
        try:
            event = json.loads(line)
        except (ValueError, RecursionError):
            continue
        if not isinstance(event, dict):
            continue
        if agent == "claude":
            message = event.get("message")
            if event.get("type") != "assistant" or not isinstance(message, dict):
                continue
            data = message.get("usage")
            if not isinstance(data, dict):
                continue
            fields = [
                data.get("input_tokens"),
                data.get("cache_read_input_tokens", 0),
                data.get("cache_creation_input_tokens", 0),
                data.get("output_tokens"),
            ]
            if all(map(_count, fields)):
                return message.get("model"), sum(fields), None, None, event.get("timestamp"), None
            continue
        payload = event.get("payload")
        if not isinstance(payload, dict):
            continue
        if event.get("type") == "turn_context" and snapshot:
            model = payload.get("model")
            break
        if event.get("type") == "compacted":
            break
        if snapshot or event.get("type") != "event_msg" or payload.get("type") != "token_count":
            continue
        info = payload.get("info")
        if not isinstance(info, dict):
            continue
        last = info.get("last_token_usage")
        if isinstance(last, dict) and _count(last.get("total_tokens")):
            snapshot = (
                last["total_tokens"],
                info.get("model_context_window"),
                info.get("total_token_usage"),
                event.get("timestamp"),
                last,
            )
    if snapshot:
        return (model, *snapshot)


def context_line(agent, sid, cwd, detail=True):
    title = agent.title()
    if not history._valid(sid, agent):
        return f"{title} · Context pending the first saved turn."
    try:
        for path in history._paths(agent, Path(cwd), sid):
            if history._directory(path, agent, sid) != Path(cwd):
                continue
            if agent == "koji":
                if path.stat().st_size > 16 * 1024 * 1024:
                    return "Koji · Checkpoint too large for usage inspection."
                data = json.loads(path.read_bytes()).get("usage", {})
                incoming, outgoing = data.get("input_tokens"), data.get("output_tokens")
                if _count(incoming) and _count(outgoing):
                    return f"Koji · API session total · {incoming:,} input · {outgoing:,} output tokens"
                continue
            snapshot = _snapshot(path, agent)
            if snapshot:
                break
        else:
            return f"{title} · No recent context snapshot."
    except (OSError, ValueError, TypeError, AttributeError, RecursionError, RuntimeError):
        return f"{title} · Context snapshot unavailable."
    model, used, window, total, timestamp, last = snapshot
    if isinstance(model, str) and re.fullmatch(r"[a-zA-Z0-9._:+-]{1,64}", model):
        title += f" · `{model}`"
    if _count(window) and window:
        pct = used * 100 / window
        label = f"{_bar(pct)} {pct:.1f}% used · {max(0, 100 - pct):.1f}% left"
        counts = f"{used:,} / {window:,} tokens · {max(0, window - used):,} free"
    else:
        label = f"{used:,} tokens · window unknown"
        counts = ""
    if not detail:
        return f"{title} · {label}"
    lines = [f"**{title}** · last recorded request{_stamp(timestamp)}", label]
    if counts:
        lines.append(counts)
    if last:
        parts = [
            f"{last[key]:,} {name}"
            for key, name in (
                ("input_tokens", "input"),
                ("cached_input_tokens", "cached"),
                ("output_tokens", "output"),
                ("reasoning_output_tokens", "reasoning"),
            )
            if _count(last.get(key))
        ]
        if parts:
            lines.append(" · ".join(parts))
    if isinstance(total, dict) and _count(total.get("total_tokens")):
        lines.append(f"Session total · {total['total_tokens']:,} tokens including repeated context")
    return "\n".join(lines)


async def context(manager, tid, detail=True):
    row = manager._thread(tid)
    entries = [(row["agent"], row["session"])]
    if peer := manager.peer_session(tid):
        entries.append(("claude" if row["agent"] == "codex" else "codex", peer))
    return "\n".join(
        [
            await asyncio.to_thread(context_line, agent, sid, row["cwd"], detail)
            for agent, sid in entries
        ]
    )


async def overview(manager, page):
    rows = manager.db.execute(
        """SELECT t.id FROM threads t LEFT JOIN activity a ON a.tid=t.id
        WHERE t.owner=? ORDER BY a.updated DESC,t.id""",
        (str(manager.config.owner_id),),
    ).fetchall()
    pages = max(1, (len(rows) + 4) // 5)
    lines = [f"**Session context** · {page}/{pages} · last recorded requests"]
    for row in rows[(page - 1) * 5 : page * 5]:
        tid = int(row[0])
        try:
            body = await context(manager, tid, False)
        except UserError:
            body = "Check thread access."
        lines.append(f"<#{tid}> · {body}")
    return "\n\n".join(lines) if len(lines) > 1 else "No linked threads on this page."


async def _read_limits():
    args = [
        "codex",
        "--disable",
        "apps",
        "--disable",
        "hooks",
        "--disable",
        "plugins",
        "app-server",
        "--stdio",
    ]
    env = {k: os.environ[k] for k in ("HOME", "LANG", "LC_ALL") if k in os.environ}
    env["PATH"] = os.pathsep.join(p for p in os.get_exec_path() if os.path.isabs(p)) or os.defpath
    proc, lifetime = await runners._spawn(args, Path.home(), env)
    try:
        await _send(
            proc,
            {
                "id": 1,
                "method": "initialize",
                "params": {"clientInfo": {"name": "nightwire", "version": "0.1.0"}},
            },
        )
        async for line in proc.stdout:
            msg = json.loads(line)
            if "method" in msg:
                continue
            if "error" in msg:
                return None
            if msg.get("id") == 1:
                await _send(proc, {"method": "initialized"})
                await _send(proc, {"id": 2, "method": "account/rateLimits/read", "params": {}})
            elif msg.get("id") == 2:
                return msg.get("result")
    finally:
        try:
            if proc.returncode is None or not proc.stdout.at_eof():
                await runners._stop(proc)
        finally:
            if lifetime is not None:
                os.close(lifetime)


def _weekly_pace(used, remaining_seconds):
    days_left = remaining_seconds / 86400
    target = 100 * (7 - days_left) / 7
    delta = used - target
    if used == 100:
        status = "🔴 Weekly quota exhausted"
    elif abs(delta) <= 1:
        status = "🟢 On pace"
    elif delta > 0:
        status = f"🟠 {delta:.1f} points over pace"
    else:
        status = f"🟢 {-delta:.1f} points under pace"
    # Insert the target between cells so it never hides a filled segment.
    filled = round(used / 5)
    marker = round(target / 5)
    bar = "█" * filled + "░" * (20 - filled)
    line = (
        f"**Pace** · `{bar[:marker]}│{bar[marker:]}` {used:g}% used · `│` {target:.1f}% target\n"
        f"**{status}**"
    )
    if days_left > 1 and used < 100:
        line += f" · {(100 - used) / days_left:.1f}% per day left"
    return line


def format_limits(result, now):
    if not isinstance(result, dict):
        return None
    indexed = result.get("rateLimitsByLimitId")
    limits = (indexed.get("codex") if isinstance(indexed, dict) else None) or result.get(
        "rateLimits"
    )
    if not isinstance(limits, dict) or limits.get("limitId") not in (None, "codex"):
        return None
    lines = []
    for key in ("primary", "secondary"):
        window = limits.get(key)
        if not isinstance(window, dict):
            continue
        used = window.get("usedPercent")
        if type(used) not in (int, float) or not 0 <= used <= 100:
            continue
        mins = window.get("windowDurationMins")
        label = key.title()
        if _count(mins) and mins:
            label = {10080: "Weekly", 1440: "Daily"}.get(
                mins, f"{mins // 60}h" if mins % 60 == 0 else f"{mins}m"
            )
        reset = window.get("resetsAt")
        if _count(reset) and reset <= now:
            continue
        when = f" · resets <t:{reset}:R> (<t:{reset}:f>)" if _count(reset) else ""
        lines.append(f"**{label}** · {_bar(100 - used)} **{100 - used:g}% left**{when}")
        if label == "Weekly" and _count(reset) and 0 < reset - now <= 7 * 86400:
            lines.append(_weekly_pace(used, reset - now))
    if lines:
        if result.get("ordinaryUsageAllowed") is False:
            lines.append("Codex reports ordinary usage is currently unavailable.")
        return "\n".join(lines)


async def account():
    try:
        async with asyncio.timeout(15):
            return format_limits(await _read_limits(), int(time()))
    except (OSError, TimeoutError, ValueError, TypeError, AttributeError, RecursionError):
        return None


UNAVAILABLE = "Live limits unavailable. Check the service account’s Codex login and CLI version."


async def report(manager, now):
    body, api = await asyncio.gather(account(), credits.line(manager, now))
    return f"**Codex · account usage** · <t:{now}:t>\n{body or UNAVAILABLE}\n\n{api}", bool(body)
