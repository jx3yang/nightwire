"""Run one Koji turn in an isolated interpreter. Only JSON goes over stdio."""

import base64
import json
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
    writable = request["writable"]

    class ChatOnly(Responses):
        def create(self, instructions, items, tools, **kwargs):
            return super().create(
                "You are Koji in a chat-only session. You cannot run commands or inspect files.",
                items,
                [],
                **kwargs,
            )

    api = (Responses if writable else ChatOnly)(key)
    if request["model"]:
        api.model = request["model"]
    cwd = Path.cwd()
    session = Session(cwd, key, session_id=request["session"])
    pending = []
    strict = request["strict"]

    def approve(command, *, mode=None):
        if not writable:
            return False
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
            strict = strict or session.ask or status == "executing"
        agent.checkpoint = lambda status: session.save(agent, status, ask=strict)
        prompt = request["prompt"]
        explicit = None
        if writable and not request["image"]:
            command, _, task = prompt.partition(" ")
            if command in ("!agent", "!swarm", "!cook") and task.strip():
                explicit = MODES[command[1:]]
                prompt = task.strip()
        if request["image"]:
            path = Path(request["image"])
            image = base64.b64encode(path.read_bytes()).decode("ascii")
            prompt = [
                {"type": "input_text", "text": prompt},
                {
                    "type": "input_image",
                    "image_url": f"data:image/{path.suffix[1:]};base64,{image}",
                },
            ]
        send("started", session=session.id)
        try:
            options = {"effort": request["effort"]} if request["effort"] else {}
            answer = agent.ask(
                prompt, modes=MODES if writable else None, explicit=explicit, **options
            )
        except ApiError:
            send("error", reason="api")
            return
        send("result", session=session.id, answer=answer)


if __name__ == "__main__":
    main()
