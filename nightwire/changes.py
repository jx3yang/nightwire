"""A short, read-only Git status, without shell interpolation or file contents."""

import asyncio
import os

from .state import UserError


async def changes(cwd):
    proc = None
    try:
        proc = await asyncio.create_subprocess_exec(
            "git",
            "--no-optional-locks",
            "-c",
            "core.fsmonitor=false",
            "status",
            "--short",
            "--branch",
            "--untracked-files=normal",
            "--ignore-submodules=all",
            "--",
            ".",
            cwd=cwd,
            env={
                "PATH": os.defpath,
                "GIT_CONFIG_NOSYSTEM": "1",
                "GIT_CONFIG_GLOBAL": os.devnull,
                "GIT_TERMINAL_PROMPT": "0",
            },
            stdout=asyncio.subprocess.PIPE,
            stderr=asyncio.subprocess.DEVNULL,
        )
        async with asyncio.timeout(8):
            data = bytearray()
            while len(data) < 1700:
                block = await proc.stdout.read(1700 - len(data))
                if not block:
                    break
                data.extend(block)
            if len(data) < 1700 and await proc.wait():
                raise UserError("Git status unavailable in this directory.")
    except (OSError, TimeoutError):
        raise UserError("Couldn't read Git status. Check Git and the project directory.") from None
    finally:
        if proc and proc.returncode is None:
            try:
                proc.kill()
            except ProcessLookupError:
                pass
            await proc.communicate()
    text = data.decode("utf-8", "replace").replace("`", "ˋ")
    suffix = "\n… truncated" if len(data) == 1700 else ""
    return f"**Working tree** · includes pre-existing changes\n```\n{text.rstrip()}{suffix}\n```"
