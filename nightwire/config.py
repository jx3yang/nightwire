import os
import tomllib
from dataclasses import dataclass
from pathlib import Path

from . import private


@dataclass(frozen=True)
class Config:
    guild_id: int
    channel_id: int
    owner_id: int
    voice_model: str | None = None
    codex_hourly: bool = False
    codex_steering: bool = True


def load(path: Path) -> Config:
    if os.name == "nt" and not private.is_private(path.parent):
        raise ValueError("Nightwire requires a private configuration directory.")
    with private.open_read(path, private=os.name == "nt") as f:
        data = tomllib.load(f)
    ids = []
    for key in ("guild_id", "channel_id", "owner_id"):
        value = data.get(key)
        if type(value) is not int or not 10**16 <= value < 2**64:
            raise ValueError(f"Expected a Discord ID for {key}.")
        ids.append(value)
    # Old project lists are deliberately ignored, even if their paths no longer exist.
    voice = data.get("voice_model")
    if voice is not None and (
        not isinstance(voice, str) or not Path(voice).is_absolute() or not Path(voice).is_dir()
    ):
        raise ValueError("voice_model must be an absolute local model directory.")
    hourly = data.get("codex_hourly", False)
    if type(hourly) is not bool:
        raise ValueError("codex_hourly must be true or false.")
    steering = data.get("codex_steering", True)
    if type(steering) is not bool:
        raise ValueError("codex_steering must be true or false.")
    return Config(*ids, voice_model=voice, codex_hourly=hourly, codex_steering=steering)


def token(path: Path) -> str:
    value = os.getenv("DISCORD_TOKEN")
    if not value:
        file = path.with_name("token")
        if not file.exists():
            raise ValueError("Set DISCORD_TOKEN or run setup to save a bot token.")
        if os.name != "nt" and file.stat().st_mode & 0o077:
            raise ValueError(f"Restrict the token file with chmod 600 {file}")
        with private.open_read(file) as stream:
            value = stream.read().decode("utf-8")
    if not value.strip():
        raise ValueError("Missing Discord bot token.")
    return value.strip()
