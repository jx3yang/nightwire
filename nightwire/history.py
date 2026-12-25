"""Read saved CLI session metadata locally. Never return transcript messages."""

import asyncio
import hashlib
import json
import os
import re
import stat
from collections.abc import Callable
from dataclasses import dataclass
from datetime import UTC, datetime
from pathlib import Path
from uuid import UUID

from .paths import workspace


@dataclass(frozen=True)
class Session:
    id: str
    updated: float
    cwd: Path

    @property
    def label(self) -> str:
        stamp = datetime.fromtimestamp(self.updated, UTC)
        return f"{stamp:%Y-%m-%d %H:%M UTC} · …{self.id[-10:]}"


def _valid(value: str, agent: str | None = None) -> bool:
    if agent == "koji":
        return isinstance(value, str) and bool(re.fullmatch("[a-f0-9]{32}", value))
    try:
        return isinstance(value, str) and str(UUID(value)) == value
    except ValueError:
        return False


CODEX_BUSY = (
    "This Codex session is open in another client. Finish the turn and use `/exit` "
    "in the terminal running it, or close the other client."
)


def codex_busy(agent, sid):
    """Best-effort check for a live Codex writer. Never create or remove a lock file."""
    if agent != "codex" or not _valid(sid):
        return False
    path = Path.home() / ".codex" / "thread-writer-locks" / f"{sid}.lock"
    try:
        if os.name == "nt":
            import msvcrt
            from .private import open_read

            with open_read(path, private=False) as stream:
                try:
                    msvcrt.locking(stream.fileno(), msvcrt.LK_NBRLCK, 1)
                except PermissionError:
                    return True
            return False
        import fcntl

        fd = os.open(path, os.O_RDONLY | os.O_NONBLOCK | os.O_NOFOLLOW)
        try:
            fcntl.flock(fd, fcntl.LOCK_SH | fcntl.LOCK_NB)
        except BlockingIOError:
            return True
        finally:
            os.close(fd)
    except (OSError, ValueError):
        # Older CLI versions may have no lock directory. Codex remains authoritative.
        pass
    return False


def _paths(agent: str, cwd: Path | None, target: str | None):
    if agent == "koji":
        root = Path(os.getenv("XDG_STATE_HOME") or Path.home() / ".local/state") / "koji-code"
        folder = hashlib.sha256(os.fsencode(cwd.resolve())).hexdigest() if cwd else "*"
        pattern = f"{folder}/{target or '*'}.json"
    elif agent == "codex":
        root = Path.home() / ".codex" / "sessions"
        pattern = f"????/??/??/rollout-*-{target or '*'}.jsonl"
    else:
        root = Path.home() / ".claude" / "projects"
        # Claude truncates long encoded directories and appends a hash.
        key = re.sub(r"[^a-zA-Z0-9]", "-", str(cwd)) if cwd else "*"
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
            if agent == "koji" and any(
                (info.st_file_attributes & stat.FILE_ATTRIBUTE_REPARSE_POINT)
                if os.name == "nt" else (info.st_uid != os.getuid() or info.st_mode & 0o077)
                for info in (path.parent.lstat(), path.lstat())
            ):
                continue
            yield path
        except (OSError, RuntimeError):
            continue


@dataclass(frozen=True)
class SavedSession:
    id: str
    agent: str
    cwd: Path


def koji_data(path, *, header=False):
    if os.name != "nt":
        with path.open("rb") as stream:
            return stream.read(32768 if header else -1)
    import pywintypes
    import win32crypt
    from .private import open_read

    # Koji encrypts the entire JSON checkpoint with current-user DPAPI.
    with open_read(path, private=False) as stream:
        try:
            data = win32crypt.CryptUnprotectData(stream.read(), None, None, None, 1)[1]
        except pywintypes.error as exc:
            raise ValueError("Unavailable Koji checkpoint") from exc
    return data[:32768] if header else data


def _directory(path: Path, agent: str, sid: str) -> Path | None:
    # Read only a bounded header. Never forward transcript contents to Discord.
    if agent == "koji":
        # Session.save writes metadata before the potentially very large history.
        header, separator, _ = koji_data(path, header=True).partition(b', "history":')
        if not separator:
            return None
        meta = json.loads(header + b"}")
        if meta.get("version") != 1 or not isinstance(meta.get("cwd"), str):
            return None
        cwd = Path(meta["cwd"])
        if (
            cwd.is_absolute()
            and hashlib.sha256(os.fsencode(cwd)).hexdigest() == path.parent.name
        ):
            return cwd
        return None
    with path.open("rb") as f:
        for _ in range(64):
            line = f.readline(1024 * 1024)
            if not line or len(line) >= 1024 * 1024 or f.tell() > 2 * 1024 * 1024:
                return None
            event = json.loads(line)
            if not isinstance(event, dict):
                return None
            if agent == "codex":
                meta = event.get("payload")
                if (
                    event.get("type") != "session_meta"
                    or not isinstance(meta, dict)
                    or meta.get("id") != sid
                    or isinstance(meta.get("source"), dict)
                ):
                    return None
            else:
                if "cwd" not in event:
                    continue
                if event.get("sessionId") != sid or event.get("isSidechain"):
                    return None
                meta = event
            raw = meta.get("cwd")
            if isinstance(raw, str):
                # Rust reports canonical paths using the extended Windows prefix.
                if os.name == "nt":
                    raw = raw.replace("\\\\?\\UNC\\", "\\\\", 1).removeprefix("\\\\?\\")
                path = Path(raw)
                if workspace(path):
                    return path
            return None
    return None


def _locate(sid: str, agent: str | None) -> SavedSession:
    matches = set()
    for provider in [agent] if agent else ["codex", "claude"]:
        for path in _paths(provider, None, sid):
            try:
                cwd = _directory(path, provider, sid)
                if cwd and cwd.is_dir() and cwd.resolve(strict=True) == cwd:
                    matches.add(SavedSession(sid, provider, cwd))
            except (ValueError, OSError, RuntimeError):
                continue
    if not matches:
        raise ValueError(
            "No matching local session with an available working directory. Check the ID and agent."
        )
    if len(matches) != 1:
        raise ValueError("Ambiguous session ID. Specify the original agent.")
    return matches.pop()


async def locate(session_id: str, agent: str | None = None) -> SavedSession:
    sid = session_id.strip().removeprefix("`").removesuffix("`").lower()
    if agent is None and _valid(sid, "koji"):
        agent = "koji"
    if not _valid(sid, agent) or agent not in (None, "codex", "claude", "koji"):
        raise ValueError(
            "Paste a full session UUID, including the hyphens, or a 32-character Koji ID."
        )
    return await asyncio.to_thread(_locate, sid, agent)


def _scan(
    agent: str,
    directories: set[Path] | None,
    limit: int | None,
    query: str = "",
    eligible: Callable[[str, Path], bool] | None = None,
) -> list[Session]:
    if (
        agent not in ("codex", "claude", "koji")
        or (limit is not None and limit < 1)
        or directories == set()
    ):
        return []
    candidates = []
    cwd = next(iter(directories)) if directories and len(directories) == 1 else None
    for path in _paths(agent, cwd, None):
        sid = path.stem[-36:] if agent == "codex" else path.stem
        if query not in sid or not _valid(sid, agent):
            continue
        try:
            candidates.append((path.stat().st_mtime, sid, path))
        except OSError:
            continue
    found = {}
    for updated, sid, path in sorted(candidates, reverse=True):
        try:
            directory = _directory(path, agent, sid)
            if (
                directory
                and sid not in found
                and (directories is None or directory in directories)
                and directory.is_dir()
                and directory.resolve(strict=True) == directory
                and (eligible is None or eligible(sid, directory))
            ):
                found[sid] = Session(sid, updated, directory)
                if limit is not None and len(found) >= limit:
                    break
        except (ValueError, OSError, RuntimeError):
            continue
    return list(found.values())


async def discover(agent: str, cwd: Path, limit: int = 25) -> list[Session]:
    """Newest first, filtered by the exact configured directory."""
    return await asyncio.to_thread(_scan, agent, {cwd}, limit)


async def recent(
    agent: str, directories: set[Path] | None, query: str, *, eligible=None
) -> list[Session]:
    return await asyncio.to_thread(_scan, agent, directories, 25, query.strip().lower(), eligible)


async def resolve(agent: str, cwd: Path, session_id: str) -> str:
    """Recheck on submission, even if the ID came from autocomplete."""
    saved = await locate(session_id, agent)
    if saved.cwd == cwd:
        return saved.id
    raise ValueError("No matching saved session for this agent and project.")


def handback(agent: str, session_id: str) -> str:
    """Generate a command to run from the project folder. No shell evaluation."""
    if agent not in ("codex", "claude", "koji") or not _valid(session_id, agent):
        raise ValueError("No valid session to hand back.")
    if agent == "koji":
        if os.name == "nt":
            return rf"C:\Projects\koji-code\koji-code.cmd resume {session_id}"
        return f"~/Projects/koji-code/koji-code resume {session_id}"
    prefix = "codex resume" if agent == "codex" else "claude --resume"
    return f"{prefix} {session_id}"


def _codex_titles() -> dict[str, str]:
    """Use explicit index names only. Never infer a title from the first message."""
    path = Path.home() / ".codex" / "session_index.jsonl"
    titles = {}
    if path.is_symlink() or not path.is_file():
        return titles
    try:
        with path.open("rb") as stream:
            # The index is append-only. Later renames win.
            for line in stream:
                try:
                    row = json.loads(line)
                except (ValueError, RecursionError):
                    continue
                if isinstance(row, dict) and _valid(row.get("id")):
                    title = row.get("thread_name")
                    if isinstance(title, str):
                        titles[row["id"]] = " ".join(title.split())[:200]
    except OSError:
        pass
    return titles


async def browse(agent: str, cwd: Path | None = None) -> list[tuple[Session, str]]:
    """Return eligible conversations newest first, including older picker results."""

    def read():
        rows = _scan(agent, {cwd} if cwd else None, None)
        titles = _codex_titles() if agent == "codex" else {}
        return [(row, titles.get(row.id, "")) for row in rows]

    return await asyncio.to_thread(read)


def generated_image(session, item):
    """Accept only completed image outputs inside this Codex session's image folder."""
    if not _valid(session) or not isinstance(item, dict):
        return None
    kind = item.get("type")
    if kind not in ("imageGeneration", "image_generation") and not (
        kind in ("Extension", "extension") and item.get("kind") == "image_gen.generation"
    ):
        return None
    raw = item.get("savedPath") or item.get("saved_path")
    if item.get("status") != "completed" or not isinstance(raw, str):
        return None
    path = Path(raw)
    if (
        path.parent == Path.home() / ".codex" / "generated_images" / session
        and path.suffix.lower() in (".png", ".jpg", ".jpeg", ".webp")
    ):
        return path
    return None


def replay_images(session, answer, since=None, *, matches_rendered=None):
    """Match the latest recorded completion to Discord before replaying its images."""
    if not _valid(session):
        return []
    try:
        directory = Path.home() / ".codex" / "generated_images" / session
        if not directory.is_dir() or (since is not None and directory.stat().st_mtime_ns < since):
            return []
        source = next(_paths("codex", None, session), None)
        if source is None:
            return []
        # Rollouts can be very large. Ignore a truncated first record.
        with source.open("rb") as stream:
            offset = max(0, stream.seek(0, 2) - 32 * 1024 * 1024)
            stream.seek(offset)
            if offset:
                stream.readline(32 * 1024 * 1024)
            records = stream.read(32 * 1024 * 1024).splitlines()
        turn = None
        images = []
        for line in reversed(records):
            if b'"event_msg"' not in line[:128]:
                continue
            if b'"task_complete"' not in line[:256] and b'"item_completed"' not in line[:256]:
                continue
            event = json.loads(line).get("payload", {})
            if event.get("type") == "task_complete":
                if turn:
                    break
                source_text = event.get("last_agent_message") or "Generated image."
                if source_text.strip() != answer.strip() and not (
                    since is None and matches_rendered and matches_rendered(source_text)
                ):
                    return []
                turn = event.get("turn_id")
                if not turn:
                    return []
            elif turn and event.get("turn_id") == turn and event.get("thread_id") == session:
                if path := generated_image(session, event.get("item")):
                    images.append(path)
        return images[::-1]
    except (OSError, ValueError, TypeError, AttributeError, RecursionError):
        return []
