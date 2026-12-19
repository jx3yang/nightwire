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

from . import config, diagnostics, gpu, koji_runner
from .discord_bot import create_client
from .manager import Manager
from .setup import setup

DEFAULT = Path.home() / ".config/nightwire/config.toml"


def doctor(path):
    agents = [name for name in ("codex", "claude") if shutil.which(name)]
    for name in ("codex", "claude"):
        print(f"{name} — {shutil.which(name) or 'missing'}")
    if koji_runner.installed():
        agents.append("koji")
        print("koji — checkout present")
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


def transient_connection(exc, client):
    # discord.py 2.7 can try to resume a websocket that was never created,
    # masking the original transport failure with None.sequence.
    if (
        isinstance(exc, AttributeError)
        and exc.name == "sequence"
        and exc.obj is None
        and client.ws is None
    ):
        exc = exc.__context__
    if isinstance(exc, discord.HTTPException):
        return exc.status == 429 or exc.status >= 500
    return isinstance(
        exc, (aiohttp.ClientConnectionError, discord.GatewayNotFound, TimeoutError, ConnectionError)
    )


async def serve(path):
    settings = config.load(path)
    token = config.token(path)
    loop = asyncio.get_running_loop()
    loop.add_signal_handler(signal.SIGTERM, asyncio.current_task().cancel)
    started = loop.time()
    for attempt in range(3):
        manager = Manager(settings, path.with_name("sessions.sqlite"))
        client = create_client(settings, manager)
        admin = client.maintenance
        async with client:
            admin.startup_phase("login")
            try:
                await client.start(token)
            except Exception as exc:
                retryable = transient_connection(exc, client)
                if not admin.booted.is_set():
                    if isinstance(exc, discord.HTTPException):
                        failure = f"HTTP {exc.status}"
                    elif retryable:
                        failure = "connection unavailable"
                    elif isinstance(exc, discord.LoginFailure):
                        failure = "login rejected"
                    else:
                        failure = "startup error"
                    admin.startup_phase(admin.phase, failure)
                if not retryable:
                    raise
                logging.getLogger("nightwire.worker").warning(
                    "Discord unavailable during %s (attempt %d)", admin.phase, attempt + 1
                )
                if (
                    admin.booted.is_set()
                    or admin.phase not in ("login", "command sync", "gateway")
                    or attempt == 2
                    or loop.time() - started >= 80
                ):
                    return 76
            else:
                return admin.exit_code
        # Discard the broken HTTP client, websocket and background tasks together.
        await asyncio.sleep(2**attempt)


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
            diagnostics.install(path, "worker")
            log = logging.getLogger("nightwire.worker")
            log.info("Worker starting")
            try:
                with gpu.activate(path.parent):
                    result = asyncio.run(serve(path))
            except (KeyboardInterrupt, asyncio.CancelledError):
                log.info("Worker stopped by signal")
                raise
            except Exception as exc:
                log.error("Worker failed", extra={"failure": exc})
                raise
            log.info("Worker stopped (exit %s)", result)
            sys.exit(result)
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
