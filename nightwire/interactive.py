"""Opt-in, one-turn stdio clients for Claude Code and Codex app-server."""

import asyncio
import json
import os
from collections.abc import Awaitable, Callable
from pathlib import Path

from . import gpu, history, windows
from .media import ImagePaths, claude_content, codex_input
from .runners import (
    Commentary,
    RunnerError,
    _command,
    _finish,
    _progress,
    _session_id,
    _spawn,
    environment,
    windows_sandbox,
)

Ask = Callable[[str, list[str]], Awaitable[str | None]]
DENIED = "Request denied or unavailable. Ask the owner in a normal reply."


async def _choice(ask, question, options):
    if not question or not 1 <= len(options) <= 25:
        return None
    if any(not isinstance(o, str) or not o.strip() for o in options) or len(set(options)) != len(
        options
    ):
        return None
    try:
        selected = await ask(question, options)
    except TimeoutError:
        return None
    return selected if selected in options else None


async def _questions(questions, ask, *, codex):
    if not questions:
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
    full_host=False,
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
    generated = False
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
                if steering:
                    steering.resume()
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
                if full_host:
                    settings["sandbox"] = "danger-full-access"
                elif writable:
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
                expected_type = (
                    "dangerFullAccess"
                    if full_host
                    else ("workspaceWrite" if writable else "readOnly")
                )
                if sb["type"] != expected_type:
                    raise RunnerError("Codex returned a different sandbox mode. No prompt sent.")
                if not full_host and sb.get("networkAccess") is not network:
                    raise RunnerError(
                        "Codex did not confirm the requested network access setting. No prompt sent."
                    )
                sandbox = {"type": sb["type"]}
                if not full_host:
                    sandbox["networkAccess"] = network
                if writable and not full_host:
                    sandbox.update(
                        writableRoots=[str(cwd)], excludeTmpdirEnvVar=True, excludeSlashTmp=True
                    )
                data = {
                    "threadId": current,
                    "approvalPolicy": "never",
                    "sandboxPolicy": sandbox,
                    "input": codex_input(prompt, image_path),
                }
                if effort:
                    data["effort"] = effort
                await call(3, "turn/start", data)
            elif expected >= 3:
                turn = result["turn"]["id"]
                if steering:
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
                        if steering:
                            steering.prepare_followup()
                        # Recent Codex builds can finish a turn with structured questions
                        # instead of sending a blocking requestUserInput RPC.
                        fallback = "\n".join([answer or ""] + [q["title"] for q in pending])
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
                                "Allow Codex commands and edits for one follow-up turn with your answers?"
                                + (
                                    " Live replies including screenshots share this approval."
                                    if steering
                                    else ""
                                ),
                                ["Deny", "Allow once"],
                            )
                            != "Allow once"
                        ):
                            raise RunnerError("Follow-up declined. Reply here to continue.")
                        data["input"][0]["text"] = "\n".join(responses)
                        pending.clear()
                        turn = answer = None
                        await call(expected, "turn/start", data)
                        continue
                    return current, answer or ("Generated image." if generated else None)
                break
            if params.get("turnId") != turn:
                continue
            if method == "error" and params.get("willRetry") is True:
                # Only forward the retry flag. Server errors can contain sensitive details.
                await emit(Commentary("Codex reported a temporary error and is retrying this turn."))
                continue
            if steering:
                await steering.observe(method, params)
            if method == "item/completed" and (
                path := history.generated_image(current, params["item"])
            ):
                await emit(path)
                generated = True
            elif method == "item/completed" and params["item"]["type"] == "agentMessage":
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
                if item["type"] == "commandExecution":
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
    image_path: ImagePaths = None,
    steering=None,
    confirm_writes: bool = True,
    network: bool = False,
    windows_access: bool = False,
    full_host: bool = False,
) -> tuple[str, str]:
    if full_host and not (writable and network and (windows_access or not windows.is_wsl())):
        raise RunnerError("Full host requires writes, network, and Windows access on WSL.")
    if agent == "claude" and full_host:
        if (
            confirm_writes
            and await _choice(
                ask,
                "Allow Claude unrestricted host and network access for this turn?",
                ["Deny", "Allow once"],
            )
            != "Allow once"
        ):
            raise RunnerError("Writable turn declined.")
        from . import runners

        return await runners.run(
            agent,
            cwd,
            prompt,
            session,
            emit,
            writable=True,
            network=network,
            windows_access=windows_access,
            full_host=True,
            model=model,
            effort=effort,
            image_path=image_path,
        )
    args = _command(agent, session, writable, model=model, effort=effort)
    if agent == "codex":
        network = bool(network and writable)
        if writable and confirm_writes:
            question = "Allow Codex to run commands and edit this workspace for this entire turn?"
            if full_host:
                host = "Windows" if os.name == "nt" else "Linux and Windows"
                question = (
                    f"Allow unrestricted {host} user access, including files outside this project "
                    "and internet access, for this entire turn?"
                )
            elif network:
                question += " This includes internet access."
            if os.name != "nt" and windows_access and not full_host:
                question += (
                    " Includes Windows PowerShell as your Windows user, outside the Linux sandbox."
                )
            if steering:
                question += " Live replies including screenshots share this approval."
            if await _choice(ask, question, ["Deny", "Allow once"]) != "Allow once":
                raise RunnerError("Writable turn declined.")
        args = [
            "codex",
            *(windows_sandbox() if os.name == "nt" and not full_host else []),
            *(
                []
                if full_host
                else ["--disable", "apps", "--disable", "hooks", "--disable", "plugins"]
            ),
            "--enable",
            "default_mode_request_user_input",
            "app-server",
            "--stdio",
        ]
    else:
        args[args.index("--tools") + 1] += ",AskUserQuestion"
        args[args.index("--permission-mode") + 1] = "default"
        args.extend(["--input-format", "stream-json", "--permission-prompt-tool", "stdio"])
    env = environment()
    if agent == "codex":
        gpu.configure(env)
    if os.name != "nt" and agent == "codex" and writable and windows_access:
        windows.configure(args, env, cwd, full_host=full_host)
    try:
        proc, lifetime = await _spawn(args, cwd, env)
    except OSError as exc:
        raise RunnerError(f"Could not start {agent}. Check installation and project.") from exc
    try:
        params = (proc, cwd, prompt, session, emit, writable, ask, image_path)
        sid, answer = await (
            _codex(*params, effort, model, steering, confirm_writes, network, full_host)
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
        await _finish(proc, lifetime)
