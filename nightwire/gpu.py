"""Expose the WSL compute device in Nightwire's ordinary Codex shells."""

import asyncio
import logging
import os
from contextlib import ExitStack, contextmanager, suppress
from contextvars import ContextVar
from pathlib import Path
from tempfile import TemporaryDirectory

DEVICE = Path("/dev/dxg")
BWRAP = Path("/usr/bin/bwrap")
_launcher = ContextVar("gpu_launcher", default=None)
log = logging.getLogger(__name__)

# Codex looks up bwrap on PATH before building its Linux sandbox. Keep its
# complete argv (including mount masks, capability drops and network policy).
# Only augment the minimal /dev mount, never parse command arguments as flags.
LAUNCHER = """#!/usr/bin/python3 -ISB
import os, sys
args = sys.argv[1:]
end = args.index("--") if "--" in args else 0
if "--new-session" in args[:end] and "--die-with-parent" in args[:end]:
    for i in range(end - 2, -1, -1):
        if args[i:i+2] == ["--dev", "/dev"]:
            args[i+2:i+2] = ["--dev-bind-try", "/dev/dxg", "/dev/dxg"]
            break
os.execv("/usr/bin/bwrap", ["bwrap", *args])
"""

CHECK = """
import ctypes as c, pathlib
if not pathlib.Path('/dev/dxg').is_char_device():
    raise SystemExit(20)
cuda = c.CDLL("libcuda.so.1")
count = c.c_int()
if cuda.cuInit(0) or cuda.cuDeviceGetCount(c.byref(count)):
    raise SystemExit(21)
print(count.value)
"""


def supported():
    return (
        os.name != "nt"
        and DEVICE.is_char_device()
        and os.access(DEVICE, os.R_OK | os.W_OK)
        and os.access(BWRAP, os.X_OK)
        and os.access("/usr/bin/python3", os.X_OK)
    )


@contextmanager
def activate(directory):
    """Private to one worker, outside project and temporary writable roots."""
    with ExitStack() as stack:
        path = None
        if supported():
            try:
                folder = Path(
                    stack.enter_context(TemporaryDirectory(dir=directory, prefix="gpu-"))
                ).resolve()
                if os.pathsep in str(folder):
                    raise ValueError("Invalid PATH entry")
                launcher = folder / "bwrap"
                launcher.write_text(LAUNCHER)
                launcher.chmod(0o500)
                path = str(folder)
                log.info("WSL GPU shell support configured")
            except (OSError, ValueError) as exc:
                log.warning("GPU launcher unavailable (%s)", type(exc).__name__)
        token = _launcher.set(path)
        try:
            yield
        finally:
            _launcher.reset(token)


def available():
    return _launcher.get() is not None and supported()


def configure(env):
    if available():
        paths = [_launcher.get(), env["PATH"], "/usr/lib/wsl/lib"]
        env["PATH"] = os.pathsep.join(paths)


def windows_devices():
    import ctypes

    try:
        driver = ctypes.WinDLL("nvcuda.dll", winmode=0x800)  # System32 only
        count = ctypes.c_int()
        if driver.cuInit(0) == 0 and driver.cuDeviceGetCount(ctypes.byref(count)) == 0:
            return count.value
    except (OSError, AttributeError):
        pass
    return 0


async def probe():
    if os.name == "nt":
        count = await asyncio.to_thread(windows_devices)
        if count:
            return f"CUDA ready on Windows host: {count} GPU(s)."
        return "CUDA unavailable on Windows. Check the NVIDIA driver and nvidia-smi."
    if not available():
        return "GPU unavailable. Check /dev/dxg, /usr/bin/bwrap and the worker startup log."
    env = {"PATH": os.pathsep.join(p for p in os.get_exec_path() if os.path.isabs(p)) or os.defpath}
    configure(env)
    try:
        with TemporaryDirectory() as tmp:
            env["HOME"] = tmp
            proc = await asyncio.create_subprocess_exec(
                "codex",
                "sandbox",
                "-c",
                'sandbox_mode="read-only"',
                "--",
                "/usr/bin/python3",
                "-I",
                "-S",
                "-c",
                CHECK,
                env=env,
                cwd=tmp,
                stdin=asyncio.subprocess.DEVNULL,
                stdout=asyncio.subprocess.PIPE,
                stderr=asyncio.subprocess.DEVNULL,
            )
            try:
                async with asyncio.timeout(15):
                    output, _ = await proc.communicate()
            finally:
                if proc.returncode is None:
                    with suppress(ProcessLookupError):
                        proc.kill()
                    await proc.wait()
            if proc.returncode == 20:
                return "The worker sees /dev/dxg but the Codex shell does not. Check Codex and bubblewrap compatibility."
            if proc.returncode == 21:
                return "The Codex shell sees /dev/dxg but CUDA initialization failed. Check the Windows driver."
            if proc.returncode == 0 and output.strip().isdigit() and 0 < int(output) < 1024:
                return f"CUDA ready · {int(output)} GPU(s) visible in the ordinary Codex shell."
    except (OSError, TimeoutError, ValueError):
        pass
    return "GPU check failed. Check codex sandbox, libcuda.so.1 and nvidia-smi in WSL."
