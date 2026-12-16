"""Read saved CLI session metadata locally. Never return transcript contents."""

import asyncio
import json
import re
from dataclasses import dataclass
from datetime import UTC, datetime
from pathlib import Path
from uuid import UUID


@dataclass(frozen=True)
class Session:
    id: str
    updated: float

    @property
    def label(self) -> str:
        stamp = datetime.fromtimestamp(self.updated, UTC)
        return f"{stamp:%Y-%m-%d %H:%M UTC} · …{self.id[-10:]}"


def _valid(value: str) -> bool:
    try:
        return isinstance(value, str) and str(UUID(value)) == value
    except ValueError:
        return False


def _paths(agent: str, cwd: Path, target: str | None):
    if agent == "codex":
        root = Path.home() / ".codex" / "sessions"
        pattern = f"????/??/??/rollout-*-{target or '*'}.jsonl"
    else:
        root = Path.home() / ".claude" / "projects"
        # Claude truncates long encoded directories and appends a hash.
        key = re.sub(r"[^a-zA-Z0-9]", "-", str(cwd))
        folder = key if len(key) <= 200 else key[:200] + "*"
        pattern = f"{folder}/{target or '*'}.jsonl"
    if not root.is_dir():
        return
    # Resolve the CLI's storage root once, reject redirected entries below it.
    root = root.resolve()
    for path in root.glob(pattern):
        try:
            if path.resolve(strict=True) != path or not path.is_file():
                continue
            yield path
        except (OSError, RuntimeError):
            continue


def _matches(path: Path, agent: str, cwd: Path, sid: str) -> bool:
    # Bounded reads tolerate large histories. Some Claude logs begin with
    # file snapshots or summary records before the first message.
    with path.open("rb") as f:
        for _ in range(64):
            line = f.readline(1024 * 1024)
            if not line or len(line) >= 1024 * 1024 or f.tell() > 2 * 1024 * 1024:
                return False
            event = json.loads(line)
            if not isinstance(event, dict):
                return False
            if agent == "codex":
                meta = event.get("payload")
                return (
                    event.get("type") == "session_meta"
                    and isinstance(meta, dict)
                    and meta.get("cwd") == str(cwd)
                    and meta.get("id") == sid
                    and not isinstance(meta.get("source"), dict)
                )
            if "cwd" in event:
                return (
                    event["cwd"] == str(cwd)
                    and event.get("sessionId") == sid
                    and not event.get("isSidechain")
                )
    return False


def _scan(agent: str, cwd: Path, limit: int, target: str | None = None) -> list[Session]:
    if agent not in ("codex", "claude") or limit < 1 or not cwd.is_dir():
        return []
    candidates = []
    for path in _paths(agent, cwd, target):
        sid = path.stem[-36:] if agent == "codex" else path.stem
        if (target and sid != target) or not _valid(sid):
            continue
        try:
            candidates.append((path.stat().st_mtime, sid, path))
        except OSError:
            continue
    found = {}
    for updated, sid, path in sorted(candidates, reverse=True):
        try:
            if sid not in found and _matches(path, agent, cwd, sid):
                found[sid] = Session(sid, updated)
                if len(found) >= limit:
                    break
        except (ValueError, OSError, RecursionError):
            continue
    return list(found.values())


async def discover(agent: str, cwd: Path, limit: int = 25) -> list[Session]:
    """Newest first, filtered by the exact configured directory."""
    return await asyncio.to_thread(_scan, agent, cwd, limit)


async def resolve(agent: str, cwd: Path, session_id: str) -> str:
    """Recheck on submission, even if the ID came from autocomplete."""
    if _valid(session_id) and await asyncio.to_thread(_scan, agent, cwd, 1, session_id):
        return session_id
    raise ValueError("No matching saved session for this agent and project.")


def handback(agent: str, session_id: str) -> str:
    """Generate a command to run from the project folder. No shell evaluation."""
    if agent not in ("codex", "claude") or not _valid(session_id):
        raise ValueError("No valid session to hand back.")
    prefix = "codex resume" if agent == "codex" else "claude --resume"
    return f"{prefix} {session_id}"
