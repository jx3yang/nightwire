"""One-shot compatibility functions. No Discord login or gateway."""
import asyncio
import base64
import json
import sys
from pathlib import Path
from time import time


async def run(data):
    cmd = data["command"]
    opts = data.get("options", {})
    if cmd == "transfer":
        from .native_task import transfer
        return transfer(Path(data["config"]), Path(opts["source"]))
    if cmd == "topics":
        from .help import GUIDES, matches
        return json.dumps([dict(name=GUIDES[k][0], value=k)
                           for k in matches(opts.get("topic", ""))[:25]])
    if cmd == "help":
        from .help import guide
        return guide(opts.get("topic", ""))
    if cmd == "gpu":
        from .gpu import probe
        return await probe()
    if cmd == "avatar":
        from .icons import avatar
        return base64.b64encode(avatar(opts.get("style", "nightwire"))).decode()
    if cmd == "voice":
        from .presentation import _transcribe
        from .config import load
        model = load(Path(data["config"])).voice_model
        if not model:
            raise ValueError("No voice model")
        return _transcribe(Path(opts["file"]).read_bytes(), model)
    from .manager import Manager
    from .config import load
    from .state import UserError
    config = Path(data["config"])
    m = Manager(load(config), config.with_name("sessions.sqlite"))
    tid = int(data["tid"])
    try:
        if cmd == "credits":
            from . import credits
            now = int(time())
            credits.configure(m, now, opts.get("api_balance"), opts.get("renews"),
                              opts.get("clear_api", False))
            return await credits.line(m, now)
        if cmd == "diff":
            from .changes import changes
            return await changes(m._thread(tid)["cwd"])
        if cmd == "close":
            if not await m.terminate(tid):
                raise ValueError("Missing thread")
            return "Session ended. Local history preserved."
        if cmd == "permissions":
            default = opts.get("scope") == "codex-default"
            mode = opts.get("mode")
            if "network" in opts and not default:
                return "Set network using scope codex-default."
            if "windows" in opts:
                return "Windows is native. Use full_host for unrestricted host access."
            if "full_host" in opts:
                if mode or "network" in opts:
                    return "Set full_host separately."
                m.set_full_host(None if default else tid, opts["full_host"])
            if default:
                network = m.codex_network(opts.get("network"))
                result = m.set_codex_default(mode) if mode else m.codex_default()
                return f"Default Ã‚Â· {result} Ã‚Â· network {network} Ã‚Â· full host {m.full_host_default()}"
            return m.permissions(tid, mode)
        raise ValueError("Unknown command")
    except UserError as exc:
        return str(exc)
    finally:
        m.db.close()


if __name__ == "__main__":
    print(json.dumps(asyncio.run(run(json.load(sys.stdin)))))
