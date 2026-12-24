"""Interactive setup for a single-owner Nightwire instance."""

import getpass
import os
import re
import warnings
from pathlib import Path

from . import private
from .paths import PROJECTS, home


def _discord_id(label: str) -> int:
    while True:
        raw = input(f"{label} ID > ").strip()
        if re.fullmatch(r"[1-9][0-9]{16,19}", raw) and int(raw) < 2**64:
            return int(raw)
        print("Paste the 17–20 digit Discord ID using Copy ID.")


def _create(path: Path, data: str) -> None:
    with private.create(path) as file:
        file.write(data)


def setup(path: Path) -> None:
    if os.path.lexists(path):
        raise FileExistsError(f"Config already exists at {path}. Edit it directly.")
    print(
        "In Discord, enable Developer Mode in User Settings → Advanced.\n"
        "Right-click your server, the private bot channel and your own profile "
        "to copy each ID."
    )
    guild = _discord_id("Server")
    channel = _discord_id("Channel")
    owner = _discord_id("Your user")
    print(f"New chats start in {PROJECTS}. Mention the folder to work on in your prompt.")
    print("New chats default to full user access. Use write:False for read-only turns.")
    lines = [
        f"guild_id = {guild}",
        f"channel_id = {channel}",
        f"owner_id = {owner}",
        "",
    ]
    token_path = path.with_name("token")
    token = ""
    if not os.path.lexists(token_path):
        print("Find the bot token in the Discord Developer Portal under your app → Bot.")
        with warnings.catch_warnings():
            # Never allow getpass to fall back to echoing input.
            warnings.simplefilter("error", getpass.GetPassWarning)
            try:
                token = getpass.getpass("Bot token (Enter to use DISCORD_TOKEN) > ").strip()
            except getpass.GetPassWarning:
                print("No secure terminal available. Set DISCORD_TOKEN before starting.")
    if path.parent == home() or not path.parent.exists():
        private.private_dir(path.parent)
    elif os.name == "nt" and not private.is_private(path.parent):
        raise ValueError("Choose a private directory for the configuration.")
    _create(path, "\n".join(lines) + "\n")
    print(f"Created {path}")
    if token:
        _create(token_path, token + "\n")
        print(f"Saved bot credentials in {token_path}")
