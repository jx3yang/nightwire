"""Nightwire's end of the isolated Koji adapter."""

import asyncio
import json
import os
import re
import signal
import sys
from contextlib import suppress
from pathlib import Path

from . import runners

ERRORS = {
    "missing": "Install a trusted koji-code checkout at ~/Projects/koji-code.",
    "auth": "Authenticate Koji locally with ~/Projects/koji-code/koji-code auth.",
    "workflow": "Finish the pending Koji workflow in the terminal, then reconnect the session.",
    "api": "Koji API request failed. Check API credits, model access, network and Koji login.",
}
FAILURE = "Koji failed. Check the local checkout, session and API configuration."


def installed():
    return (Path.home() / "Projects/koji-code/koji/agent.py").is_file()


async def run(
    agent,
    cwd,
    prompt,
    session,
    emit,
    *,
    writable,
    ask,
    strict=False,
    model=None,
    effort=None,
    image_path=None,
):
    if session and not re.fullmatch("[a-f0-9]{32}", session):
        raise runners.RunnerError("Invalid Koji session ID.")
    args = [
        sys.executable,
        "-I",
        "-B",
        "-S",
        str(Path(__file__).with_name("koji_bridge.py").resolve()),
    ]
    env = runners.environment()
    if os.environ.get("XDG_STATE_HOME"):
        env["XDG_STATE_HOME"] = os.environ["XDG_STATE_HOME"]
    try:
        proc, lifetime = await runners._spawn(args, cwd, env)
    except OSError as exc:
        raise runners.RunnerError(FAILURE) from exc
    approved = False
    current = answer = None
    try:
        request = dict(
            prompt=prompt,
            session=session,
            writable=writable,
            strict=strict,
            model=model,
            effort=effort,
            image=str(image_path) if image_path else None,
        )
        proc.stdin.write(json.dumps(request).encode() + b"\n")
        await proc.stdin.drain()
        async for line in proc.stdout:
            event = json.loads(line)
            kind = event["type"]
            if kind == "error":
                raise runners.RunnerError(ERRORS.get(event["reason"], FAILURE))
            if kind == "started":
                current = event["session"]
                if not re.fullmatch("[a-f0-9]{32}", current) or (session and current != session):
                    raise runners.RunnerError(FAILURE)
                await emit("Koji · Thinking…")
            elif kind == "commentary":
                await emit(runners.Commentary(event["text"]))
            elif kind == "approval" and writable and current:
                mode = event["mode"]
                choices = ["Deny", "Allow once"]
                if not strict and not event["strict"]:
                    choices.append("Allow turn")
                allowed = approved and len(choices) == 3
                if not allowed:
                    label = f"Delegate to {mode}" if mode else "Run Bash"
                    decision = await ask(
                        f"{label}? Koji runs as your OS user with host file and network access. "
                        "Delegation can incur additional API charges.\n\n" + event["command"],
                        choices,
                    )
                    approved = decision == "Allow turn" and decision in choices
                    allowed = approved or decision == "Allow once"
                proc.stdin.write(b"yes\n" if allowed else b"no\n")
                await proc.stdin.drain()
                await emit("Koji · Working…" if allowed else "Koji · Tool denied")
            elif kind == "result" and current and event["session"] == current:
                answer = event["answer"]
            else:
                raise runners.RunnerError(FAILURE)
        if await proc.wait() or not isinstance(answer, str) or not answer.strip():
            raise runners.RunnerError(FAILURE)
        return current, answer.strip()
    except (ValueError, KeyError, TypeError, OSError) as exc:
        raise runners.RunnerError(FAILURE) from exc
    finally:
        proc.stdin.close()
        try:
            if proc.returncode is None:
                # Koji cleans up Bash's separate process group on KeyboardInterrupt.
                with suppress(ProcessLookupError, TimeoutError):
                    os.killpg(proc.pid, signal.SIGINT)
                    await asyncio.wait_for(proc.wait(), 2)
                if proc.returncode is None:
                    await runners._stop(proc)
        finally:
            if lifetime is not None:
                os.close(lifetime)
