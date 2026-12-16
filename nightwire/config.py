import os
import re
import tomllib
from dataclasses import dataclass
from pathlib import Path

from .projects import Discovery

# Spaces cannot collide with configured or discovered project aliases.
GENERAL = "general chat"
GENERAL_WRITE = "general edits"


@dataclass(frozen=True)
class Config:
    guild_id: int
    channel_id: int
    owner_id: int
    projects: dict[str, Path]
    writable: frozenset[str] = frozenset()
    interactive: frozenset[str] = frozenset()
    voice_model: str | None = None
    discovery: Discovery | None = None
    codex_hourly: bool = False
    codex_steering: bool = False


def load(path: Path) -> Config:
    with path.open("rb") as f:
        data = tomllib.load(f)
    ids = []
    for key in ("guild_id", "channel_id", "owner_id"):
        value = data.get(key)
        if type(value) is not int or not 10**16 <= value < 2**64:
            raise ValueError(f"Expected a Discord ID for {key}.")
        ids.append(value)
    projects = {}
    entries = data.get("projects", {})
    if not isinstance(entries, dict):
        raise ValueError("Expected a [projects] table.")
    discover = data.get("discover", True)
    if not isinstance(discover, bool):
        raise ValueError("discover must be true or false.")
    for name, raw in entries.items():
        if not re.fullmatch("[a-z0-9_-]{1,32}", name) or not isinstance(raw, str):
            raise ValueError("Invalid project alias or directory.")
        folder = Path(raw).expanduser()
        if not folder.is_absolute() or not folder.is_dir():
            raise ValueError(f"Set an existing absolute directory for {name}.")
        folder = folder.resolve()
        if path.resolve().is_relative_to(folder) or path.with_name(
            "token"
        ).resolve().is_relative_to(folder):
            raise ValueError("Keep the configuration and token outside project directories.")
        projects[name] = folder
    discovery = Discovery(path, projects) if discover else None
    if discovery:
        projects = discovery.initial()
    elif not projects:
        raise ValueError("Add a project or enable discovery.")
    writable = data.get("writable", [])
    if not isinstance(writable, list) or any(
        not isinstance(name, str) or name not in projects for name in writable
    ):
        raise ValueError("writable must be an array of configured project names.")
    interactive = data.get("interactive", [])
    if not isinstance(interactive, list) or any(
        not isinstance(name, str) or name not in projects for name in interactive
    ):
        raise ValueError("interactive must be an array of configured project names.")
    general_writable = data.get("general_writable", False)
    if not isinstance(general_writable, bool):
        raise ValueError("general_writable must be true or false.")
    if general_writable:
        writable.append(GENERAL_WRITE)
        interactive.append(GENERAL_WRITE)
    voice = data.get("voice_model")
    if voice is not None and (
        not isinstance(voice, str) or not Path(voice).is_absolute() or not Path(voice).is_dir()
    ):
        raise ValueError("voice_model must be an absolute local model directory.")
    hourly = data.get("codex_hourly", False)
    if type(hourly) is not bool:
        raise ValueError("codex_hourly must be true or false.")
    steering = data.get("codex_steering", False)
    if type(steering) is not bool:
        raise ValueError("codex_steering must be true or false.")
    return Config(
        *ids,
        projects,
        frozenset(writable),
        frozenset(interactive),
        voice,
        discovery,
        hourly,
        steering,
    )


def token(path: Path) -> str:
    value = os.getenv("DISCORD_TOKEN")
    if not value:
        file = path.with_name("token")
        if not file.exists():
            raise ValueError("Set DISCORD_TOKEN or run setup to save a bot token.")
        if file.stat().st_mode & 0o077:
            raise ValueError(f"Restrict the token file with chmod 600 {file}")
        value = file.read_text()
    if not value.strip():
        raise ValueError("Missing Discord bot token.")
    return value.strip()
