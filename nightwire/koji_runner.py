"""Nightwire's end of the isolated Koji adapter."""

import asyncio
import json
import os
import re
import signal
import sys
from contextlib import suppress
from pathlib import Path

from . import gpu, paths, runners, windows
from .media import image_paths

ERRORS = {
    "missing": f"Install a trusted koji-code checkout at {paths.PROJECTS}/koji-code.",
    "session": "Koji checkpoint missing in this folder. Restore it or use /ask agent:koji for a new session.",
    "bash": "Install Git for Windows with Git Bash to run Koji.",
    "auth": "Run koji-code auth in your local Koji checkout.",
    "workflow": "Finish the pending Koji workflow in the terminal, then reconnect the session.",
    "api": "Koji API request failed. Check API credits, model access, network and Koji login.",
}
FAILURE = "Koji failed. Check the local checkout, session and API configuration."


def installed():
    return (paths.projects() / "koji-code/koji/agent.py").is_file()


async def run(
    agent,
    cwd,
    prompt,
    session,
    emit,
    *,
    writable,
    ask,
    confirm_writes=True,
    network=False,
    windows_access=False,
    full_host=False,
    model=None,
    effort=None,
    image_path=None,
):
    if not installed():
        raise runners.RunnerError(ERRORS["missing"])
    if session and not re.fullmatch("[a-f0-9]{32}", session):
        raise runners.RunnerError("Invalid Koji session ID.")
    if full_host and not (writable and network and (windows_access or not windows.is_wsl())):
        raise runners.RunnerError("Full host requires writes and network.")
    network = bool(writable and network)
    windows_access = bool(os.name != "nt" and writable and windows_access)
    if writable and confirm_writes:
        question = (
            "Allow Koji and its workers to run commands and edit this workspace for this turn?"
        )
        if full_host:
            question = "Allow Koji and workers unrestricted user access outside this folder, including internet access, for this turn?"
        elif network:
            question += " This includes internet access."
        if windows_access and not full_host:
            question += " Includes Windows PowerShell as your Windows user outside the sandbox."
        if await ask(question, ["Deny", "Allow once"]) != "Allow once":
            raise runners.RunnerError("Writable turn declined.")
    args = [
        sys.executable,
        "-I",
        "-B",
        "-S",
        "-X",
        "utf8",
        str(Path(__file__).with_name("koji_bridge.py").resolve()),
        str(paths.projects() / "koji-code"),
    ]
    sandbox = None
    if os.name == "nt" and not full_host:
        binary = runners.executable("codex")
        if not binary:
            raise runners.RunnerError("Restricted Koji turns require the native Codex CLI.")
        sandbox = [binary, "sandbox", *runners.windows_sandbox()]
    env = runners.environment()
    gpu.configure(env)
    if full_host and windows_access:
        windows.configure(args, env, cwd, full_host=True)
    if os.environ.get("XDG_STATE_HOME"):
        env["XDG_STATE_HOME"] = os.environ["XDG_STATE_HOME"]
    try:
        proc, lifetime = await runners._spawn(args, cwd, env)
    except OSError as exc:
        raise runners.RunnerError(FAILURE) from exc
    current = answer = None
    try:
        request = dict(
            prompt=prompt,
            sandbox=sandbox,
            session=session,
            writable=writable,
            network=network,
            windows_access=windows_access,
            full_host=full_host,
            model=model,
            effort=effort,
            images=[str(path) for path in image_paths(image_path)],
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
            elif kind == "powershell" and windows_access and not full_host and current:
                script = event["script"]
                if not script.strip() or len(script) > windows.MAX_SCRIPT or "\x00" in script:
                    raise runners.RunnerError("Invalid PowerShell script.")
                try:
                    code, output = await windows.execute(script)
                except (OSError, UnicodeError) as exc:
                    raise runners.RunnerError(
                        "Windows PowerShell unavailable or timed out."
                    ) from exc
                result = dict(exit_code=code, output=output, timed_out=False)
                proc.stdin.write(json.dumps(result).encode() + b"\n")
                await proc.stdin.drain()
            elif kind == "approval" and current:
                allowed = True
                if event["strict"]:
                    mode = event["mode"]
                    label = f"Delegate to {mode}" if mode else "Run command"
                    decision = await ask(
                        f"{label}? Saved Koji session requires approval.\n\n" + event["command"],
                        ["Deny", "Allow once"],
                    )
                    allowed = decision == "Allow once"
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
        if os.name != "nt" and proc.returncode is None:
            # Let Koji clean up its separate Bash process group.
            with suppress(ProcessLookupError, TimeoutError):
                os.killpg(proc.pid, signal.SIGINT)
                await asyncio.wait_for(proc.wait(), 2)
        await runners._finish(proc, lifetime)
