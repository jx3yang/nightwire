"""Run one Koji turn in an isolated interpreter. Only JSON goes over stdio."""

import base64
import json
import shlex
import sys
import tempfile
from pathlib import Path


def send(kind, **fields):
    print(json.dumps(dict(type=kind, **fields)), flush=True)


def main():
    checkout = Path.home() / "Projects/koji-code"
    if not (checkout / "koji/agent.py").is_file():
        send("error", reason="missing")
        return
    sys.path.insert(0, str(checkout))
    from koji.agent import Agent
    from koji.api import ApiError, Responses
    from koji.cli import MODES
    from koji.credentials import load_key
    from koji.session import Session
    from koji.shell import Shell

    request = json.loads(input())
    try:
        key = load_key()
    except (OSError, ValueError):
        send("error", reason="auth")
        return
    # This interpreter serves one turn. Cover the Shell instances Koji creates
    # for delegated workers too, retaining its process group and timeout handling.
    original_run = Shell.run
    mode = "workspace-write" if request["writable"] else "read-only"
    network = str(request["network"]).lower()
    windows_prefix = "powershell.exe -Command "

    def run(shell, command):
        if request["windows_access"] and command.startswith(windows_prefix):
            send("powershell", script=command.removeprefix(windows_prefix))
            return json.loads(input())
        policy = (
            f"sandbox_workspace_write={{network_access={network}, "
            f"writable_roots=[{json.dumps(str(shell.scratch))}], "
            "exclude_tmpdir_env_var=true, exclude_slash_tmp=true}"
        )
        args = [
            "codex",
            "sandbox",
            "-c",
            f'sandbox_mode="{mode}"',
            "-c",
            policy,
            "--",
            "/bin/bash",
            "--noprofile",
            "--norc",
            "-c",
            command,
        ]
        return original_run(shell, "exec " + shlex.join(args))

    if not request["full_host"]:
        Shell.run = run

    class NightwireResponses(Responses):
        def create(self, instructions, items, tools, **kwargs):
            instructions += f"\nBash runs in a {mode} sandbox. Network access is {network}."
            if request["windows_access"]:
                instructions += (
                    " For Windows, start a Bash tool call with powershell.exe -Command "
                    "followed by raw PowerShell script without outer quotes. "
                    "It runs as the Windows user outside the sandbox."
                )
            return super().create(instructions, items, tools, **kwargs)

    api = Responses(key) if request["full_host"] else NightwireResponses(key)
    if request["model"]:
        api.model = request["model"]
    cwd = Path.cwd()
    session = Session(cwd, key, session_id=request["session"])
    pending = []
    strict = False

    def approve(command, *, mode=None):
        if pending:
            send("commentary", text=pending.pop())
        send("approval", command=command, mode=mode, strict=strict)
        return input() == "yes"

    with tempfile.TemporaryDirectory(prefix="koji-") as scratch:
        agent = Agent(api, Shell(cwd, Path(scratch)), approve, pending.append)
        if request["session"]:
            status = session.restore(agent)
            if agent.workflow:
                send("error", reason="workflow")
                return
            strict = session.ask or status == "executing"
        agent.checkpoint = lambda status: session.save(agent, status, ask=strict)
        prompt = request["prompt"]
        explicit = None
        if not request["images"]:
            command, _, task = prompt.partition(" ")
            if command in ("!agent", "!swarm", "!cook") and task.strip():
                explicit = MODES[command[1:]]
                prompt = task.strip()
        if request["images"]:
            prompt = [{"type": "input_text", "text": prompt}]
            for path in map(Path, request["images"]):
                image = base64.b64encode(path.read_bytes()).decode("ascii")
                prompt.append(
                    {
                        "type": "input_image",
                        "image_url": f"data:image/{path.suffix[1:]};base64,{image}",
                    }
                )
        send("started", session=session.id)
        try:
            options = {"effort": request["effort"]} if request["effort"] else {}
            answer = agent.ask(prompt, modes=MODES, explicit=explicit, **options)
        except ApiError:
            send("error", reason="api")
            return
        send("result", session=session.id, answer=answer)


if __name__ == "__main__":
    main()
