"""Per-turn Windows PowerShell integration for Codex. Local stdio MCP only."""

import asyncio
import json
import os
import platform
import sys
from pathlib import Path

POWERSHELL = Path("/mnt/c/Windows/System32/WindowsPowerShell/v1.0/powershell.exe")
SERVER = "nightwire_windows"
MAX_SCRIPT = 16384
MAX_OUTPUT = 32768
TOOL = {
    "name": "powershell",
    "description": (
        "Run a noninteractive Windows PowerShell script as the signed-in Windows user "
        "on this WSL host. Use only for the owner's requested Windows work. "
        "Use explicit Windows paths. No elevated privileges. Do not print credentials."
    ),
    "inputSchema": {
        "type": "object",
        "properties": {"script": {"type": "string", "minLength": 1, "maxLength": MAX_SCRIPT}},
        "required": ["script"],
        "additionalProperties": False,
    },
}

# Read the complete UTF-8 script as data from stdin. Never place user input in
# the process list or interpret it through a Linux shell.
_DRIVER = """
$ErrorActionPreference = 'Stop'
[Console]::InputEncoding = New-Object System.Text.UTF8Encoding($false)
[Console]::OutputEncoding = New-Object System.Text.UTF8Encoding($false)
$code = [Console]::In.ReadToEnd()
& ([ScriptBlock]::Create($code))
if ($null -ne $LASTEXITCODE) { exit $LASTEXITCODE }
"""


def configure(args, env, cwd):
    """Register only for this Codex process. No persistent Codex config edits."""
    for key in ("WSL_INTEROP", "WSL_DISTRO_NAME"):
        if os.environ.get(key):
            env[key] = os.environ[key]
    params = {
        "command": sys.executable,
        "args": ["-I", "-S", "-B", str(Path(__file__).resolve())],
        "cwd": str(cwd),
        "env_vars": ["WSL_INTEROP", "WSL_DISTRO_NAME"],
        "enabled_tools": ["powershell"],
        "enabled": True,
        "required": True,
        "tool_timeout_sec": 70,
    }
    table = ", ".join(
        f"{key} = {json.dumps(value, ensure_ascii=False)}" for key, value in params.items()
    )
    args[1:1] = ["-c", f"mcp_servers.{SERVER} = {{ {table} }}"]


async def execute(script, timeout=60):
    env = {
        k: os.environ[k]
        for k in ("WSL_INTEROP", "WSL_DISTRO_NAME", "LANG", "LC_ALL")
        if k in os.environ
    }
    proc = await asyncio.create_subprocess_exec(
        str(POWERSHELL),
        "-NoLogo",
        "-NoProfile",
        "-NonInteractive",
        "-Command",
        _DRIVER,
        env=env,
        stdin=asyncio.subprocess.PIPE,
        stdout=asyncio.subprocess.PIPE,
        stderr=asyncio.subprocess.STDOUT,
    )
    output = bytearray()
    try:
        async with asyncio.timeout(timeout):
            proc.stdin.write(script.encode("utf-8"))
            proc.stdin.close()
            while chunk := await proc.stdout.read(8192):
                if len(output) <= MAX_OUTPUT:
                    output.extend(chunk[: MAX_OUTPUT + 1 - len(output)])
            code = await proc.wait()
    finally:
        if proc.returncode is None:
            try:
                proc.kill()
            except ProcessLookupError:
                pass
            await proc.wait()
    text = output[:MAX_OUTPUT].decode("utf-8", "replace").strip()
    if len(output) > MAX_OUTPUT:
        text += "\n[Output truncated]"
    return code, text


async def probe():
    if "microsoft" not in platform.release().lower() or not POWERSHELL.is_file():
        return False
    try:
        code, output = await execute("Write-Output 'nightwire-ready'", timeout=8)
        return code == 0 and output == "nightwire-ready"
    except (OSError, TimeoutError):
        return False


def result(text, error=False):
    return {"content": [{"type": "text", "text": text}], "isError": error}


def request(method, params):
    if method == "initialize":
        version = params.get("protocolVersion")
        if version not in ("2024-11-05", "2025-03-26", "2025-06-18", "2025-11-25"):
            version = "2025-11-25"
        return {
            "protocolVersion": version,
            "capabilities": {"tools": {}},
            "serverInfo": {"name": SERVER, "version": "1.0.0"},
        }
    if method == "ping":
        return {}
    if method == "tools/list":
        return {"tools": [TOOL]}
    if method == "tools/call" and params.get("name") == "powershell":
        args = params.get("arguments")
        script = args.get("script") if isinstance(args, dict) else None
        if (
            not isinstance(script, str)
            or not script.strip()
            or len(script) > MAX_SCRIPT
            or "\x00" in script
            or len(args) != 1
        ):
            return result(
                "Expected a single non-empty PowerShell script of up to 16384 characters.", True
            )
        try:
            code, text = asyncio.run(execute(script))
        except TimeoutError:
            return result("PowerShell timed out. Inspect Windows state before retrying.", True)
        except (OSError, UnicodeError):
            return result("PowerShell unavailable. Check WSL interop in Nightwire.", True)
        return result(f"Exit {code}\n{text}", code != 0)
    return None


def main():
    for line in sys.stdin.buffer:
        try:
            msg = json.loads(line)
            if not isinstance(msg, dict) or "id" not in msg:
                continue
            reply = {"jsonrpc": "2.0", "id": msg["id"]}
            params = msg.get("params", {})
            answer = request(msg.get("method"), params) if isinstance(params, dict) else None
            if answer is None:
                reply["error"] = {"code": -32601, "message": "Unsupported request"}
            else:
                reply["result"] = answer
            print(json.dumps(reply), flush=True)
        except (ValueError, RecursionError):
            continue


if __name__ == "__main__":
    main()
