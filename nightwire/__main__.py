import argparse
import asyncio
import logging
import os
import shutil
import signal
import sys
from pathlib import Path

import aiohttp
import discord

from . import config
from .discord_bot import create_client
from .manager import Manager
from .setup import setup

DEFAULT = Path.home() / ".config/nightwire/config.toml"


def doctor(path):
    agents = [name for name in ("codex", "claude") if shutil.which(name)]
    for name in ("codex", "claude"):
        print(f"{name} — {shutil.which(name) or 'missing'}")
    settings = config.load(path)
    if settings.discovery and not settings.projects:
        print("No Git projects yet. Watching ~/Projects for new checkouts.")
    for name, directory in settings.projects.items():
        mode = "edits enabled" if name in settings.writable else "read-only"
        protocol = "interactive" if name in settings.interactive else "standard"
        print(f"{name} ({mode}, {protocol}) — {directory}")
    if settings.voice_model:
        from importlib.util import find_spec

        if (
            find_spec("faster_whisper") is None
            or not (Path(settings.voice_model) / "tokenizer.json").is_file()
        ):
            print("Voice unavailable. Install faster-whisper and check the model directory.")
    config.token(path)
    if not agents:
        raise ValueError("Install and sign in to at least one CLI.")
    print("Local configuration OK. Logins and Discord access haven't been tested.")


async def serve(path):
    settings = config.load(path)
    token = config.token(path)
    manager = Manager(settings, path.with_name("sessions.sqlite"))
    client = create_client(settings, manager)
    loop = asyncio.get_running_loop()
    loop.add_signal_handler(signal.SIGTERM, asyncio.current_task().cancel)
    async with client:
        try:
            await client.start(token)
        except (aiohttp.ClientConnectionError, discord.GatewayNotFound, TimeoutError):
            logging.warning("Discord connection unavailable. Retry when online.")
            return 76
        except discord.HTTPException as exc:
            if exc.status != 429 and exc.status < 500:
                raise
            logging.warning("Discord temporarily unavailable (HTTP %d).", exc.status)
            return 76
    return client.maintenance.exit_code


def main():
    os.umask(0o077)
    parser = argparse.ArgumentParser(description="Talk to your local coding agents on Discord.")
    parser.add_argument("action", choices=["setup", "doctor", "run"], default="run", nargs="?")
    parser.add_argument("--config", type=Path, default=DEFAULT)
    args = parser.parse_args()
    path = args.config.expanduser().absolute()
    logging.basicConfig(level=logging.INFO, format="%(levelname)s %(name)s %(message)s")
    try:
        if args.action == "setup":
            setup(path)
        elif args.action == "doctor":
            doctor(path)
        else:
            sys.exit(asyncio.run(serve(path)))
    except (KeyboardInterrupt, asyncio.CancelledError):
        return
    except discord.LoginFailure:
        sys.exit("Discord rejected the bot token. Check the Bot tab in the Developer Portal.")
    except discord.PrivilegedIntentsRequired:
        sys.exit("Enable Message Content Intent in the Discord Developer Portal.")
    except discord.HTTPException as exc:
        sys.exit(
            f"Discord HTTP {exc.status}. Check the server ID, bot installation and permissions."
        )
    except FileNotFoundError:
        sys.exit(f"Missing {path}. Run nightwire setup first.")
    except (ValueError, OSError, EOFError) as exc:
        sys.exit(str(exc))


if __name__ == "__main__":
    main()
