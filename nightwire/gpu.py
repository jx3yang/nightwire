"""Per-turn WSL GPU tool. Only the isolated child receives the GPU device."""

import asyncio
import json
import os
import sys
from pathlib import Path
from tempfile import TemporaryDirectory

SERVER = "nightwire_gpu"
DEVICE = Path("/dev/dxg")
BWRAP = Path("/usr/bin/bwrap")
OUTPUT = "nightwire-gpu-output"
LIMIT = 32768
TIMEOUT = 1800


def available():
    return DEVICE.is_char_device() and os.access(DEVICE, os.R_OK | os.W_OK) and BWRAP.is_file()


def configure(args, cwd, writable):
    if not available():
        return
    params = {
        "command": sys.executable,
        "args": ["-I", "-S", "-B", str(Path(__file__).resolve()), "write" if writable else "read"],
        "cwd": str(cwd),
        "enabled_tools": ["gpu_run"],
        "enabled": True,
        "tool_timeout_sec": TIMEOUT + 15,
    }
    table = ", ".join(
        f"{key} = {json.dumps(val, ensure_ascii=False)}" for key, val in params.items()
    )
    # With approvalPolicy=never, tools that would prompt are rejected. Grant
    # only this isolated tool, never the entire server or other MCP servers.
    table += ', tools.gpu_run.approval_mode = "approve"'
    args[1:1] = ["-c", f"mcp_servers.{SERVER} = {{ {table} }}"]


def tool(writable):
    return {
        "name": "gpu_run",
        "description": (
            "Use for all WSL GPU/CUDA work, including nvidia-smi and PyTorch checks. "
            "The ordinary Codex shell can hide the GPU. Run a Bash script offline in the "
            "read-only project at /workspace. Use .venv/bin/python if available. "
            "Scratch /tmp disappears after the call. Maximum 30 minutes. "
            + (
                "Save results under /output (project/nightwire-gpu-output)."
                if writable
                else "No persistent writes. Return results via stdout."
            )
        ),
        "inputSchema": {
            "type": "object",
            "properties": {"script": {"type": "string", "minLength": 1, "maxLength": 16384}},
            "required": ["script"],
            "additionalProperties": False,
        },
    }


def command(output_fd):
    # Build a fresh root. Never mount the host home, host IPC sockets or Windows drives.
    args = [
        str(BWRAP),
        "--unshare-all",
        "--die-with-parent",
        "--new-session",
        "--cap-drop",
        "ALL",
        "--ro-bind",
        "/usr",
        "/usr",
        "--ro-bind",
        "/sys",
        "/sys",
        "--proc",
        "/proc",
        "--dev",
        "/dev",
        "--tmpfs",
        "/dev/shm",
        "--tmpfs",
        "/tmp",
        "--dev-bind",
        str(DEVICE),
        str(DEVICE),
    ]
    for path in (
        "/bin",
        "/lib",
        "/lib64",
        "/opt",
        "/etc/ld.so.cache",
        "/etc/alternatives",
        "/etc/localtime",
    ):
        args.extend(["--ro-bind-try", path, path])
    args.extend(["--ro-bind", ".", "/workspace", "--chdir", "/workspace"])
    if output_fd is not None:
        args.extend(["--bind-fd", str(output_fd), "/output"])
    return [*args, "--", "/bin/bash", "--noprofile", "--norc", "-s"]


async def execute(script, writable, timeout=TIMEOUT, *, cwd=None):
    if not available():
        raise OSError("GPU unavailable")
    fd = None
    if writable:
        Path(OUTPUT).mkdir(mode=0o700, exist_ok=True)
        # Pin the directory so a project symlink cannot redirect writes.
        fd = os.open(OUTPUT, os.O_DIRECTORY | os.O_NOFOLLOW | os.O_PATH)
    try:
        proc = await asyncio.create_subprocess_exec(
            *command(fd),
            cwd=cwd,
            pass_fds=() if fd is None else (fd,),
            env={
                "HOME": "/tmp",
                "PATH": "/usr/lib/wsl/lib:/usr/local/cuda/bin:/usr/local/bin:/usr/bin:/bin",
                "LD_LIBRARY_PATH": "/usr/lib/wsl/lib",
                "LANG": "C.UTF-8",
                "PYTHONDONTWRITEBYTECODE": "1",
            },
            stdin=asyncio.subprocess.PIPE,
            stdout=asyncio.subprocess.PIPE,
            stderr=asyncio.subprocess.STDOUT,
        )
    finally:
        if fd is not None:
            os.close(fd)
    data = bytearray()
    try:
        async with asyncio.timeout(timeout):
            proc.stdin.write(script.encode())
            proc.stdin.close()
            while chunk := await proc.stdout.read(8192):
                if len(data) <= LIMIT:
                    data.extend(chunk[: LIMIT + 1 - len(data)])
            code = await proc.wait()
    finally:
        if proc.returncode is None:
            try:
                proc.kill()
            except ProcessLookupError:
                pass
            await proc.wait()
    text = data[:LIMIT].decode("utf-8", "replace")
    return code, text + ("\n[Output truncated]" if len(data) > LIMIT else "")


async def probe():
    if not available():
        return "GPU tool unavailable. Check /dev/dxg access and /usr/bin/bwrap in the Nightwire service."
    script = """exec /usr/bin/python3 -I -S - <<'PYTHON'
import ctypes as c
cuda = c.CDLL("libcuda.so.1")
count = c.c_int()
if cuda.cuInit(0) or cuda.cuDeviceGetCount(c.byref(count)):
    raise SystemExit(1)
print(count.value)
PYTHON"""
    try:
        with TemporaryDirectory() as tmp:
            code, output = await execute(script, False, timeout=15, cwd=tmp)
        if code == 0 and output.strip().isdecimal() and 0 < int(output) < 1024:
            return f"CUDA ready · {int(output)} GPU(s) visible to Nightwire. Use gpu_run for GPU commands."
    except (OSError, TimeoutError, ValueError):
        pass
    return "GPU probe failed. Check WSL CUDA drivers and bubblewrap user namespace support."


def run(params, writable):
    fields = params.get("arguments")
    script = fields.get("script") if isinstance(fields, dict) else None
    if (
        not isinstance(script, str)
        or not script.strip()
        or "\0" in script
        or len(script) > 16384
        or len(fields) != 1
    ):
        return "Expected one Bash script of up to 16384 characters.", True
    try:
        code, output = asyncio.run(execute(script, writable))
    except TimeoutError:
        return "GPU command timed out. Check partial output before retrying.", True
    except (OSError, UnicodeError):
        return "GPU unavailable. Check WSL /dev/dxg, bubblewrap and the output directory.", True
    return f"Exit {code}\n{output}", code != 0


if __name__ == "__main__":
    # Isolated Python excludes the project from module search.
    sys.path.insert(0, str(Path(__file__).resolve().parent.parent))
    from nightwire.stdio import serve

    writable = sys.argv[1:] == ["write"]
    serve(SERVER, tool(writable), lambda params: run(params, writable))
