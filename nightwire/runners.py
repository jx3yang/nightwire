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

from . import gpu, history, windows
from .media import ImagePaths, claude_content, image_paths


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


MODEL_ID = re.compile(r"[a-zA-Z0-9][a-zA-Z0-9_.:+/\[\]-]{0,127}")


def effort_levels(agent):
    common = {"low", "medium", "high", "xhigh"}
    return common | ({"minimal", "none"} if agent in ("codex", "koji") else {"max", "ultracode"})


def _command(
    agent: str,
    session: str | None,
    writable: bool,
    *,
    model: str | None = None,
    effort: str | None = None,
    full_host: bool = False,
) -> list[str]:
    overrides = []
    if model:
        if not MODEL_ID.fullmatch(model):
            raise RunnerError("Enter a valid model name.")
        overrides.extend(["--model", model])
    if effort:
        if effort not in effort_levels(agent):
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
        args = ["codex", "exec", "--json", "--skip-git-repo-check"]
        if full_host:
            sandbox = "danger-full-access"
        else:
            args.append("--ignore-user-config")
        args.extend(["--sandbox", sandbox, *overrides])
        if session:
            args.extend(["resume", session])
        return [*args, "-"]
    if agent == "claude":
        args = ["claude", "-p", "--verbose", "--output-format", "stream-json"]
        if full_host:
            args.extend(["--permission-mode", "bypassPermissions"])
        else:
            tools = "Read,Glob,Grep" + (",Edit,Write" if writable else "")
            args.extend(
                [
                    "--restricted",
                    "--disable-slash-commands",
                    "--disallowedTools",
                    "mcp__*",
                    "--tools",
                    tools,
                    "--permission-mode",
                    "acceptEdits" if writable else "dontAsk",
                ]
            )
        args.extend(overrides)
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


def environment():
    # A relative PATH entry could run an executable supplied by the project.
    paths = os.environ.get("PATH", os.defpath).split(os.pathsep)
    env = {k: os.environ[k] for k in ("HOME", "LANG", "LC_ALL") if k in os.environ}
    env["PATH"] = os.pathsep.join(p for p in paths if os.path.isabs(p)) or os.defpath
    return env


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
    emit: Callable[[str | Path], Awaitable[None]],
    *,
    writable: bool = False,
    network: bool = False,
    windows_access: bool = False,
    full_host: bool = False,
    model: str | None = None,
    effort: str | None = None,
    image_path: ImagePaths = None,
) -> tuple[str, str]:
    """Use local CLI logins. Never pass service credentials or prompt text in argv."""
    if full_host and not (writable and network and (windows_access or not windows.is_wsl())):
        raise RunnerError("Full host requires writes, network, and Windows access on WSL.")
    args = _command(agent, session, writable, model=model, effort=effort, full_host=full_host)
    if agent == "codex" and writable and not full_host:
        args[2:2] = ["-c", f"sandbox_workspace_write.network_access={str(network).lower()}"]
    if image_path:
        if agent == "codex":
            args[2:2] = [arg for path in image_paths(image_path) for arg in ("--image", str(path))]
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
    env = environment()
    if agent == "codex":
        gpu.configure(env)
    if (agent == "codex" or full_host) and writable and windows_access:
        windows.configure(args, env, cwd, full_host=full_host)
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
                elif kind == "item.completed" and (
                    path := history.generated_image(current, event["item"])
                ):
                    await emit(path)
                    answer = answer or "Generated image."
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
