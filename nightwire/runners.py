"""One local CLI turn per process. Emit public messages and fixed tool activity labels."""

import asyncio
import json
import os
import re
import signal
import sys
from collections.abc import Awaitable, Callable
from contextlib import suppress
from pathlib import Path
from uuid import UUID

from . import gpu, windows
from .media import claude_content


class Commentary(str):
    """A public agent progress message, distinct from a transient activity label."""


class RunnerError(RuntimeError):
    """Safe to display in Discord."""


def _session_id(value: object) -> str:
    if isinstance(value, str):
        with suppress(ValueError):
            if str(UUID(value)) == value:
                return value
    raise RunnerError("The CLI did not provide a valid session ID.")


def _command(
    agent: str,
    session: str | None,
    writable: bool,
    *,
    model: str | None = None,
    effort: str | None = None,
) -> list[str]:
    overrides = []
    if model:
        if not re.fullmatch(r"[a-zA-Z0-9][a-zA-Z0-9_.:+/\[\]-]{0,127}", model):
            raise RunnerError("Enter a valid model name.")
        overrides.extend(["--model", model])
    if effort:
        levels = {"low", "medium", "high", "xhigh"}
        levels.update({"minimal", "none"} if agent == "codex" else {"max", "ultracode"})
        if effort not in levels:
            raise RunnerError("Unsupported effort for this agent.")
        overrides.extend(
            ["-c", f'model_reasoning_effort="{effort}"']
            if agent == "codex"
            else ["--effort", effort]
        )
    if session is not None:
        _session_id(session)
    if agent == "codex":
        sandbox = "workspace-write" if writable else "read-only"
        args = ["codex", "exec", "--json", "--ignore-user-config", "--sandbox", sandbox, *overrides]
        if session:
            if not writable:
                args.append("--skip-git-repo-check")
            args.extend(["resume", session])
        return [*args, "-"]
    if agent == "claude":
        tools = "Read,Glob,Grep" + (",Edit,Write" if writable else "")
        args = [
            "claude",
            "-p",
            "--verbose",
            "--output-format",
            "stream-json",
            "--restricted",
            "--disable-slash-commands",
            "--disallowedTools",
            "mcp__*",
            "--tools",
            tools,
            "--permission-mode",
            "acceptEdits" if writable else "dontAsk",
            *overrides,
        ]
        if session:
            args.extend(["--resume", session])
        return args
    raise RunnerError("Unknown agent.")


def _progress(event: dict) -> str | None:
    if event.get("type") == "item.started":
        if (
            event["item"]["type"] == "mcp_tool_call"
            and event["item"].get("server") == windows.SERVER
        ):
            return "Running Windows PowerShell…"
        if event["item"]["type"] == "mcp_tool_call" and event["item"].get("server") == gpu.SERVER:
            return "Running GPU command…"
        return {
            "command_execution": "Running a command…",
            "file_change": "Editing files…",
            "web_search": "Searching the web…",
            "mcp_tool_call": "Using a tool…",
        }.get(event["item"]["type"])
    if event.get("type") == "item.completed":
        item = event["item"]
        if item["type"] == "command_execution":
            return (
                "Checking command results…"
                if item.get("exit_code") == 0
                else "Reviewing command output…"
            )
        if item["type"] == "file_change":
            return "Checking edits…"
        if item["type"] == "todo_list":
            steps = item.get("items", [])
            done = sum(bool(step.get("completed")) for step in steps)
            return f"Plan · {done} of {len(steps)} steps done"
    if event.get("type") == "assistant":
        for block in event["message"]["content"]:
            if block.get("type") == "tool_use":
                if block.get("name") in ("Edit", "Write"):
                    return "Editing files…"
                return {
                    "Grep": "Searching file contents…",
                    "Glob": "Finding files…",
                    "AskUserQuestion": "Waiting for a reply…",
                }.get(block.get("name"), "Inspecting files…")
    return None


async def _spawn(args, cwd, env):
    reader = writer = None
    try:
        if os.getenv("NIGHTWIRE_CONTROL"):
            reader, writer = os.pipe()
            guard = Path(__file__).with_name("guard.py").resolve()
            args = [sys.executable, "-I", "-S", str(guard), str(reader), *args]
        proc = await asyncio.create_subprocess_exec(
            *args,
            cwd=cwd,
            env=env,
            start_new_session=True,
            pass_fds=(reader,) if reader is not None else (),
            limit=8 * 1024 * 1024,
            stdin=asyncio.subprocess.PIPE,
            stdout=asyncio.subprocess.PIPE,
            stderr=asyncio.subprocess.DEVNULL,
        )
        return proc, writer
    except BaseException:
        if writer is not None:
            os.close(writer)
        raise
    finally:
        if reader is not None:
            os.close(reader)


async def _stop(proc: asyncio.subprocess.Process) -> None:
    # Kill descendants too, including children that inherited the stdout pipe.
    with suppress(ProcessLookupError):
        os.killpg(proc.pid, signal.SIGKILL)
    await proc.communicate()


async def run(
    agent: str,
    cwd: Path,
    prompt: str,
    session: str | None,
    emit: Callable[[str], Awaitable[None]],
    *,
    writable: bool = False,
    network: bool = False,
    windows_access: bool = False,
    model: str | None = None,
    effort: str | None = None,
    image_path: Path | None = None,
) -> tuple[str, str]:
    """Use local CLI logins. Never pass service credentials or prompt text in argv."""
    args = _command(agent, session, writable, model=model, effort=effort)
    if agent == "codex" and writable:
        args[2:2] = ["-c", f"sandbox_workspace_write.network_access={str(network).lower()}"]
    if (
        agent == "codex"
        and not writable
        and not session
        and cwd == (Path.home() / "Projects").resolve()
    ):
        args.insert(2, "--skip-git-repo-check")
    if image_path:
        if agent == "codex":
            args[2:2] = ["--image", str(image_path)]
        else:
            args.extend(["--input-format", "stream-json"])
            prompt = (
                json.dumps(
                    {
                        "type": "user",
                        "message": {"role": "user", "content": claude_content(prompt, image_path)},
                    }
                )
                + "\n"
            )
    # A relative PATH entry could run an executable supplied by the project.
    paths = os.environ.get("PATH", os.defpath).split(os.pathsep)
    env = {k: os.environ[k] for k in ("HOME", "LANG", "LC_ALL") if k in os.environ}
    env["PATH"] = os.pathsep.join(p for p in paths if os.path.isabs(p)) or os.defpath
    if agent == "codex":
        gpu.configure(args, cwd, writable)
    if agent == "codex" and writable and windows_access:
        windows.configure(args, env, cwd)
    try:
        proc, lifetime = await _spawn(args, cwd, env)
    except OSError as exc:
        raise RunnerError(
            f"Could not start {agent}. Check its installation and project path."
        ) from exc

    assert proc.stdin and proc.stdout
    answer = None
    current = None
    complete = False
    failure = RunnerError(f"{agent} failed. Check the local CLI version, login and project access.")
    try:
        with suppress(BrokenPipeError, ConnectionResetError):
            proc.stdin.write(prompt.encode())
            await proc.stdin.drain()
            proc.stdin.close()
            await proc.stdin.wait_closed()
        async for line in proc.stdout:
            if not line.strip():
                continue
            event = json.loads(line)
            kind = event["type"]
            if agent == "codex":
                if kind == "thread.started":
                    current = event["thread_id"]
                elif kind == "item.completed" and event["item"]["type"] == "agent_message":
                    item = event["item"]
                    if item["text"].strip():
                        if item.get("phase") == "commentary":
                            await emit(Commentary(item["text"]))
                        else:
                            answer = item["text"]
                elif kind == "turn.completed":
                    complete = True
                elif kind == "turn.failed":
                    raise failure
            elif kind == "result":
                if event.get("is_error") or event.get("subtype") != "success":
                    raise failure
                current, answer = event["session_id"], event["result"]
                complete = True
            if label := _progress(event):
                await emit(label)
        code = await proc.wait()
    except (ValueError, KeyError, TypeError, AttributeError) as exc:
        raise RunnerError(f"Unexpected {agent} CLI output. Check the installed version.") from exc
    finally:
        try:
            if proc.returncode is None or not proc.stdout.at_eof():
                await _stop(proc)
        finally:
            if lifetime is not None:
                os.close(lifetime)

    if code or not complete or not isinstance(answer, str) or not answer.strip():
        raise failure
    if session and current != session:
        raise RunnerError(f"{agent} did not resume the expected conversation.")
    return _session_id(current), answer.strip()
