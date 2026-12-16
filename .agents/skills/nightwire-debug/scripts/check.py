"""Local Nightwire diagnostics. Emit fixed labels and counts, never raw settings or errors."""

import hashlib
import json
import os
import re
import shutil
import stat
import sys
import tomllib
from pathlib import Path

ROOT = Path(__file__).resolve().parents[4]


def config_summary(path):
    try:
        with path.open("rb") as stream:
            data = tomllib.load(stream)
    except FileNotFoundError:
        return "missing"
    except (OSError, ValueError):
        return "unreadable or invalid TOML"
    for key in ("guild_id", "channel_id", "owner_id"):
        value = data.get(key)
        if type(value) is not int or not 10**16 <= value < 2**64:
            return f"invalid {key}"
    flags = []
    for key, default in (("discover", True), ("general_writable", False)):
        enabled = data.get(key, default)
        if type(enabled) is not bool:
            return f"invalid {key}"
        flags.append(f"{key}={'on' if enabled else 'off'}")
    for key in ("writable", "interactive"):
        aliases = data.get(key, [])
        if not isinstance(aliases, list) or not all(isinstance(a, str) for a in aliases):
            return f"invalid {key}"
        flags.append(f"{key}={len(aliases)} aliases")
    return ", ".join(flags)


def token_summary(path):
    if os.environ.get("DISCORD_TOKEN", "").strip():
        return "environment variable set in this shell"
    try:
        info = path.lstat()
    except FileNotFoundError:
        return "no local token file or shell variable"
    except OSError:
        return "metadata unavailable"
    if not stat.S_ISREG(info.st_mode):
        return "check file type"
    if info.st_mode & 0o077:
        return "file permissions too broad"
    return "private file present" if info.st_size else "empty file"


def modules(folder):
    result = {}
    for path in folder.rglob("*.py"):
        if path.is_symlink() or not path.is_file():
            raise ValueError
        result[path.relative_to(folder)] = hashlib.sha256(path.read_bytes()).digest()
    if Path("__main__.py") not in result:
        raise ValueError
    return result


def release_summary(runtime):
    try:
        data = json.loads((runtime / "state.json").read_bytes())
    except FileNotFoundError:
        return "no saved supervisor state"
    except (OSError, ValueError):
        return "unreadable supervisor state"
    name = data.get("current") if isinstance(data, dict) else None
    if not isinstance(name, str) or not re.fullmatch(
        r"(local|remote)-[0-9a-f]{10}-[0-9a-f]{12}-[0-9a-f]{6}", name
    ):
        return "no recognized release"
    try:
        release = runtime / "releases" / name / "nightwire"
        if release.resolve() != release.absolute():
            return "check release path"
        match = modules(release) == modules(ROOT / "nightwire")
    except (OSError, ValueError, RuntimeError):
        return "worker sources missing or unreadable"
    return f"{name} · worker Python files {'match' if match else 'differ from'} checkout"


def trial_summary(runtime):
    try:
        data = json.loads((runtime / "last-trial.json").read_bytes())
        if not isinstance(data, dict) or data.get("phase") not in (
            "login",
            "command sync",
            "gateway",
            "database",
            "private channel",
            "bot permissions",
            "supervisor acceptance",
            "queue recovery",
            "online",
        ):
            return "unknown"
        failure = data.get("failure")
        if isinstance(failure, str) and re.fullmatch(
            r"HTTP [0-9]{3}|login rejected|connection unavailable|check failed|startup error",
            failure,
        ):
            return f"{data['phase']} ({failure})"
        return data["phase"]
    except (OSError, ValueError):
        return "no recorded stage"


def main():
    base = Path.home() / ".config/nightwire"
    print("Python", sys.version.split()[0])
    print("Checkout venv", "present" if (ROOT / ".venv/bin/nightwire").is_file() else "missing")
    for cli in ("git", "codex", "claude"):
        print(cli, "on PATH" if shutil.which(cli) else "absent from PATH")
    print("Config", config_summary(base / "config.toml"))
    print("Credential source", token_summary(base / "token"))
    print("Saved release", release_summary(base / "runtime"))
    print("Latest trial", trial_summary(base / "runtime"))
    print("Use /health to confirm a live worker. Logins and Discord access are untested.")


if __name__ == "__main__":
    main()
