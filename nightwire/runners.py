"""One local CLI turn per process. Emit public messages and fixed tool activity labels."""

import asyncio
import json
import os
import re
import shutil
import signal
import subprocess
import sys
import tomllib
from collections.abc import Awaitable, Callable
from contextlib import suppress
from pathlib import Path
from uuid import UUID

from . import gpu, history, windows
from .media import ImagePaths, claude_content, image_paths
from .paths import workspace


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
    keys = ["HOME", "LANG", "LC_ALL"]
    if os.name == "nt":
        keys.extend(
            "SYSTEMROOT SYSTEMDRIVE WINDIR COMSPEC PATHEXT USERPROFILE HOMEDRIVE HOMEPATH "
            "USERNAME USERDOMAIN APPDATA LOCALAPPDATA PROGRAMDATA PROGRAMFILES PROGRAMFILES(X86) "
            "PROGRAMW6432 TEMP TMP PROCESSOR_ARCHITECTURE NUMBER_OF_PROCESSORS PSMODULEPATH".split()
        )
    env = {k: os.environ[k] for k in keys if k in os.environ}
    env["PATH"] = os.pathsep.join(p for p in paths if workspace(Path(p)))
    if os.name != "nt":
        env["PATH"] = env["PATH"] or os.defpath
    return env


def executable(name):
    """Resolve native binaries without searching the current directory or invoking cmd."""
    paths = environment()["PATH"]
    if os.name != "nt":
        return shutil.which(name, path=paths)
    for directory in paths.split(os.pathsep):
        if not directory:
            continue
        binary = Path(directory) / (name + ".exe")
        if name == "codex":
            # WinGet may expose a .cmd alias. The packaged binary requires its original name.
            manifest = binary.with_name("codex-package.json")
            if manifest.is_file():
                try:
                    entry = json.loads(manifest.read_text(encoding="utf-8-sig"))["entrypoint"]
                    if Path(entry).name != entry or not entry.lower().endswith(".exe"):
                        return None
                    binary = binary.with_name(entry)
                except (ValueError, OSError, KeyError, TypeError):
                    return None
        if binary.is_file():
            return str(binary)
    return None


def windows_sandbox():
    # Without a Windows backend, even workspace-write can negotiate read-only.
    # Restricted exec ignores user config, so carry over only the backend name.
    try:
        with (Path.home() / ".codex/config.toml").open("rb") as stream:
            settings = tomllib.load(stream).get("windows", {})
    except FileNotFoundError:
        settings = {}
    except (ValueError, OSError):
        raise RunnerError("Check the Windows sandbox in your Codex config.") from None
    backend = settings.get("sandbox", "unelevated") if isinstance(settings, dict) else None
    if backend not in ("unelevated", "elevated"):
        raise RunnerError("Check the Windows sandbox in your Codex config.")
    return ["-c", f'windows.sandbox="{backend}"']


def _native_args(args):
    if Path(args[0]).is_absolute():
        return args
    binary = executable(args[0])
    if not binary:
        raise FileNotFoundError(args[0])
    return [binary, *args[1:]]


async def _spawn(args, cwd, env):
    reader = writer = None
    options = {}
    try:
        if os.name == "nt":
            from .winjob import Job

            writer = Job()
            args = writer.agent_command(_native_args(args))
            options["creationflags"] = subprocess.CREATE_NO_WINDOW
        elif os.getenv("NIGHTWIRE_CONTROL"):
            reader, writer = os.pipe()
            guard = Path(__file__).with_name("guard.py").resolve()
            args = [sys.executable, "-I", "-S", str(guard), str(reader), *args]
            options["pass_fds"] = (reader,)
        proc = await asyncio.create_subprocess_exec(
            *args,
            cwd=cwd,
            env=env,
            start_new_session=os.name != "nt",
            **options,
            limit=8 * 1024 * 1024,
            stdin=asyncio.subprocess.PIPE,
            stdout=asyncio.subprocess.PIPE,
            stderr=asyncio.subprocess.DEVNULL,
        )
        return proc, writer
    except BaseException:
        _close(writer)
        raise
    finally:
        if reader is not None:
            os.close(reader)


def _close(lifetime):
    if os.name == "nt" and lifetime is not None:
        lifetime.close()
    elif lifetime is not None:
        os.close(lifetime)


async def _stop(proc: asyncio.subprocess.Process, lifetime) -> None:
    # Kill descendants too, including children that inherited the stdout pipe.
    if os.name == "nt":
        await lifetime.stop()
    else:
        with suppress(ProcessLookupError):
            os.killpg(proc.pid, signal.SIGKILL)
    await proc.communicate()


async def _finish(proc, lifetime):
    try:
        if proc.returncode is None or not proc.stdout.at_eof():
            await _stop(proc, lifetime)
    finally:
        _close(lifetime)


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
    if os.name == "nt" and agent == "codex" and not full_host:
        args[2:2] = windows_sandbox()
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
    if os.name != "nt" and (agent == "codex" or full_host) and writable and windows_access:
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
        await _finish(proc, lifetime)

    if code or not complete or not isinstance(answer, str) or not answer.strip():
        raise failure
    if session and current != session:
        raise RunnerError(f"{agent} did not resume the expected conversation.")
    return _session_id(current), answer.strip()
