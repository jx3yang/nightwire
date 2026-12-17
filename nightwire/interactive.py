"""Opt-in, one-turn stdio clients for Claude Code and Codex app-server."""

import asyncio
import json
import os
from collections.abc import Awaitable, Callable
from pathlib import Path

from . import gpu, windows
from .media import claude_content
from .runners import (
    Commentary,
    RunnerError,
    _command,
    _progress,
    _session_id,
    _spawn,
    _stop,
)

Ask = Callable[[str, list[str]], Awaitable[str | None]]
DENIED = "Request denied or unavailable. Ask the owner in a normal reply."


async def _choice(ask, question, options):
    if not question or len(question) > 1800 or not 1 <= len(options) <= 5:
        return None
    if len(set(options)) != len(options) or any(not o.strip() or len(o) > 80 for o in options):
        return None
    try:
        async with asyncio.timeout(300):
            selected = await ask(question, options)
    except TimeoutError:
        return None
    return selected if selected in options else None


async def _questions(questions, ask, *, codex):
    if not 1 <= len(questions) <= 4:
        return None
    answers = {}
    for q in questions:
        if q.get("isSecret") or q.get("multiSelect") or not q.get("options"):
            return None
        key = q["id"] if codex else q["question"]
        options = [o["label"] for o in q["options"]]
        descriptions = [
            f"{o['label']} — {o['description']}" for o in q["options"] if o.get("description")
        ]
        answer = await _choice(ask, "\n".join([q["question"], *descriptions]), options)
        if answer is None or key in answers:
            return None
        answers[key] = {"answers": [answer]} if codex else answer
    return answers


async def _permission(request, cwd, writable, ask):
    denied = {"behavior": "deny", "message": DENIED}
    if request.get("subtype") != "can_use_tool":
        return denied
    tool = request["tool_name"]
    data = request["input"]
    if tool == "AskUserQuestion":
        answers = await _questions(data["questions"], ask, codex=False)
        if not answers:
            return denied
        return {"behavior": "allow", "updatedInput": {**data, "answers": answers}}
    if writable and tool in ("Edit", "Write"):
        path = Path(data["file_path"])
        if not path.is_absolute() or not path.resolve().is_relative_to(cwd.resolve()):
            return denied
        question = f"Claude requests one {tool} on {str(path)!r}. File contents are omitted."
        if await _choice(ask, question, ["Deny", "Allow once"]) == "Allow once":
            return {"behavior": "allow", "updatedInput": data}
    return denied


async def _send(proc, msg):
    proc.stdin.write((json.dumps(msg) + "\n").encode())
    await proc.stdin.drain()


async def _claude(proc, cwd, prompt, session, emit, writable, ask, image_path):
    await _send(
        proc,
        {
            "type": "control_request",
            "request_id": "init",
            "request": {"subtype": "initialize", "hooks": None},
        },
    )
    ready = False
    async for line in proc.stdout:
        msg = json.loads(line)
        kind = msg["type"]
        if kind == "control_response" and msg["response"]["request_id"] == "init":
            if ready or msg["response"]["subtype"] != "success":
                raise RunnerError("Claude initialization failed.")
            ready = True
            await _send(
                proc,
                {
                    "type": "user",
                    "message": {"role": "user", "content": claude_content(prompt, image_path)},
                    "parent_tool_use_id": None,
                    "session_id": session or "",
                },
            )
        elif kind == "control_request":
            decision = await _permission(msg["request"], cwd, writable and ready, ask)
            await _send(
                proc,
                {
                    "type": "control_response",
                    "response": {
                        "subtype": "success",
                        "request_id": msg["request_id"],
                        "response": decision,
                    },
                },
            )
        elif kind == "result" and ready:
            if msg.get("is_error") or msg["subtype"] != "success":
                break
            return msg["session_id"], msg["result"]
        elif label := _progress(msg):
            await emit(label)
    raise RunnerError("Claude interactive session failed. Check CLI version and login.")


async def _codex(
    proc,
    cwd,
    prompt,
    session,
    emit,
    writable,
    ask,
    image_path,
    effort,
    model,
    steering=None,
    confirm_writes=True,
    network=False,
):
    async def call(number, method, params):
        await _send(proc, {"id": number, "method": method, "params": params})

    await call(
        1,
        "initialize",
        {
            "clientInfo": {"name": "nightwire", "version": "0.1.0"},
            "capabilities": {"experimentalApi": True},
        },
    )
    current = turn = answer = None
    pending = []
    expected = 1
    async for line in proc.stdout:
        msg = json.loads(line)
        method = msg.get("method")
        params = msg.get("params", {})
        if "id" in msg and method:
            if (
                method == "item/tool/requestUserInput"
                and turn
                and (params["threadId"], params["turnId"]) == (current, turn)
            ):
                answers = await _questions(params["questions"], ask, codex=True)
                if not answers:
                    raise RunnerError("Question unanswered. Reply in the thread to continue.")
                await _send(proc, {"id": msg["id"], "result": {"answers": answers}})
            elif method in (
                "item/commandExecution/requestApproval",
                "item/fileChange/requestApproval",
            ):
                await _send(proc, {"id": msg["id"], "result": {"decision": "decline"}})
            else:
                raise RunnerError("Unsupported Codex permission or input request. Stopped.")
        elif "id" in msg:
            if steering and await steering.acknowledge(msg):
                continue
            if msg["id"] != expected or "error" in msg:
                break
            result = msg["result"]
            if expected == 1:
                await _send(proc, {"method": "initialized"})
                settings = {
                    "cwd": str(cwd),
                    "approvalPolicy": "never",
                    "sandbox": "workspace-write" if writable else "read-only",
                }
                if writable:
                    # thread/start and thread/resume apply local defaults before
                    # turn/start. Pin the same restrictions at both boundaries.
                    settings["config"] = {
                        "sandbox_workspace_write": {
                            "network_access": network,
                            "writable_roots": [],
                            "exclude_tmpdir_env_var": True,
                            "exclude_slash_tmp": True,
                        }
                    }
                if model:
                    settings["model"] = model
                if session:
                    # Codex retains the history. Returning it to Nightwire in one
                    # JSON line can exceed the bounded subprocess reader.
                    settings.update(threadId=session, excludeTurns=True)
                await call(2, "thread/resume" if session else "thread/start", settings)
            elif expected == 2:
                current = _session_id(result["thread"]["id"])
                sb = result["sandbox"]
                if session and session != current:
                    raise RunnerError("Codex returned a different session. No prompt sent.")
                if result["approvalPolicy"] != "never":
                    raise RunnerError("Codex returned a different approval policy. No prompt sent.")
                if Path(result["cwd"]).resolve() != cwd.resolve():
                    raise RunnerError("Codex returned a different workspace. No prompt sent.")
                if sb["type"] != ("workspaceWrite" if writable else "readOnly"):
                    raise RunnerError("Codex returned a different sandbox mode. No prompt sent.")
                if sb.get("networkAccess") is not network:
                    raise RunnerError(
                        "Codex did not confirm the requested network access setting. No prompt sent."
                    )
                sandbox = {"type": sb["type"], "networkAccess": network}
                if writable:
                    sandbox.update(
                        writableRoots=[str(cwd)], excludeTmpdirEnvVar=True, excludeSlashTmp=True
                    )
                data = {
                    "threadId": current,
                    "approvalPolicy": "never",
                    "sandboxPolicy": sandbox,
                    "input": [{"type": "text", "text": prompt, "text_elements": []}],
                }
                if image_path:
                    data["input"].append({"type": "localImage", "path": str(image_path)})
                if effort:
                    data["effort"] = effort
                await call(3, "turn/start", data)
            elif expected in (3, 4):
                turn = result["turn"]["id"]
                if steering and expected == 3:
                    steering.start(proc, current, turn)
            else:
                break
            expected += 1
        elif turn and params.get("threadId") == current:
            if method == "turn/completed" and params["turn"]["id"] == turn:
                if steering:
                    await steering.complete()
                if params["turn"]["status"] == "completed":
                    if pending:
                        # Recent Codex builds can finish a turn with structured questions
                        # instead of sending a blocking requestUserInput RPC.
                        fallback = "\n".join([answer or ""] + [q["title"] for q in pending])
                        if expected > 4 or len(pending) > 4:
                            return current, fallback
                        responses = []
                        for question in pending:
                            value = await _choice(
                                ask, question["title"], question.get("options") or []
                            )
                            if value is None:
                                return current, fallback
                            responses.append(f"{question['title']} — {value}")
                        if (
                            writable
                            and confirm_writes
                            and await _choice(
                                ask,
                                "Allow Codex commands and edits for one follow-up turn with your answers?",
                                ["Deny", "Allow once"],
                            )
                            != "Allow once"
                        ):
                            return current, "Follow-up declined. Reply here to continue."
                        data["input"][0]["text"] = "\n".join(responses)
                        pending.clear()
                        turn = answer = None
                        await call(expected, "turn/start", data)
                        continue
                    return current, answer
                break
            if params.get("turnId") != turn:
                continue
            if method == "item/completed" and params["item"]["type"] == "agentMessage":
                item = params["item"]
                if item.get("questions"):
                    pending.extend(item["questions"])
                if item["text"].strip() and item.get("phase") != "commentary":
                    answer = item["text"]
                elif item["text"].strip():
                    await emit(Commentary(item["text"]))
            elif method == "turn/plan/updated":
                plan = params.get("plan") or []
                if plan:
                    done = sum(step.get("status") == "completed" for step in plan)
                    await emit(f"Plan · {done} of {len(plan)} steps done")
            elif method == "item/started":
                item = params["item"]
                label = {
                    "commandExecution": "Running a command…",
                    "fileChange": "Editing files…",
                    "webSearch": "Searching the web…",
                    "mcpToolCall": "Using a tool…",
                    "collabAgentToolCall": "Working with another agent…",
                }.get(item["type"])
                if item["type"] == "mcpToolCall" and item.get("server") == windows.SERVER:
                    label = "Running Windows PowerShell…"
                if item["type"] == "mcpToolCall" and item.get("server") == gpu.SERVER:
                    label = "Running GPU command…"
                if item["type"] == "commandExecution":
                    # Only use the action category. Commands and arguments may contain secrets.
                    actions = item.get("commandActions") or []
                    if len(actions) == 1:
                        label = {
                            "read": "Reading a file…",
                            "listFiles": "Listing files…",
                            "search": "Searching files…",
                        }.get(actions[0].get("type"), label)
                if label:
                    await emit(label)
            elif method == "item/completed":
                item = params["item"]
                if item["type"] == "mcpToolCall" and item.get("server") == gpu.SERVER:
                    await emit("Checking GPU results…")
                elif item["type"] == "commandExecution":
                    await emit(
                        "Checking command results…"
                        if item.get("exitCode") == 0
                        else "Reviewing command output…"
                    )
                elif item["type"] == "fileChange":
                    await emit("Checking edits…")
    raise RunnerError("Codex interactive session failed. Check CLI version and login.")


async def run(
    agent: str,
    cwd: Path,
    prompt: str,
    session: str | None,
    emit,
    *,
    ask: Ask,
    writable: bool = False,
    model: str | None = None,
    effort: str | None = None,
    image_path: Path | None = None,
    steering=None,
    confirm_writes: bool = True,
    network: bool = False,
    windows_access: bool = False,
) -> tuple[str, str]:
    args = _command(agent, session, writable, model=model, effort=effort)
    if agent == "codex":
        network = bool(network and writable)
        if writable and confirm_writes:
            question = "Allow Codex to run commands and edit this workspace for this entire turn?"
            if network:
                question += " This includes internet access."
            if windows_access:
                question += (
                    " Includes Windows PowerShell as your Windows user, outside the Linux sandbox."
                )
            if steering:
                question += " Live text follow-ups share this approval."
            if await _choice(ask, question, ["Deny", "Allow once"]) != "Allow once":
                raise RunnerError("Writable turn declined.")
        args = [
            "codex",
            "--disable",
            "apps",
            "--disable",
            "hooks",
            "--disable",
            "plugins",
            "--enable",
            "default_mode_request_user_input",
            "app-server",
            "--stdio",
        ]
    else:
        args[args.index("--tools") + 1] += ",AskUserQuestion"
        args[args.index("--permission-mode") + 1] = "default"
        args.extend(["--input-format", "stream-json", "--permission-prompt-tool", "stdio"])
    env = {key: os.environ[key] for key in ("HOME", "LANG", "LC_ALL") if key in os.environ}
    env["PATH"] = os.pathsep.join(p for p in os.get_exec_path() if os.path.isabs(p)) or os.defpath
    if agent == "codex":
        gpu.configure(args, cwd, writable)
    if agent == "codex" and writable and windows_access:
        windows.configure(args, env, cwd)
    try:
        proc, lifetime = await _spawn(args, cwd, env)
    except OSError as exc:
        raise RunnerError(f"Could not start {agent}. Check installation and project.") from exc
    try:
        params = (proc, cwd, prompt, session, emit, writable, ask, image_path)
        sid, answer = await (
            _codex(*params, effort, model, steering, confirm_writes, network)
            if agent == "codex"
            else _claude(*params)
        )
        if (session and sid != session) or not isinstance(answer, str) or not answer.strip():
            raise RunnerError("Invalid interactive session or missing answer.")
        return _session_id(sid), answer.strip()
    except (ValueError, TypeError, KeyError, AttributeError, OSError) as exc:
        if isinstance(exc.__context__, asyncio.LimitOverrunError):
            raise RunnerError(
                f"A {agent} response exceeded the message limit. Check /status before retrying."
            ) from exc
        raise RunnerError(f"Unexpected {agent} interactive protocol response.") from exc
    finally:
        try:
            if proc.returncode is None or not proc.stdout.at_eof():
                await _stop(proc)
        finally:
            if lifetime is not None:
                os.close(lifetime)
