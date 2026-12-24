"""One short-lived, renewable idle-sleep inhibitor for all active agents."""

import asyncio
import logging
import platform
import sys
from pathlib import Path

log = logging.getLogger(__name__)

# Run on the Windows host under WSL. Keep the request on one OS thread.
# The pipe closes on shutdown. The deadline also handles a wedged WSL VM.
WINDOWS = r"""
$ErrorActionPreference = 'Stop'
try {
Add-Type -TypeDefinition @'
using System;
using System.Threading;
using System.Runtime.InteropServices;
public static class NightwirePower {
    [DllImport("kernel32.dll")]
    static extern uint SetThreadExecutionState(uint flags);
    public static void Hold() {
        const uint continuous = 0x80000000;
        if (SetThreadExecutionState(continuous | 1) == 0) throw new Exception();
        try {
            var pulse = new AutoResetEvent(false);
            var closed = new ManualResetEvent(false);
            var input = new Thread(() => {
                try { while (Console.ReadLine() == "hold") pulse.Set(); }
                finally { closed.Set(); }
            });
            input.IsBackground = true;
            input.Start();
            Console.WriteLine("ready");
            Console.Out.Flush();
            while (WaitHandle.WaitAny(new WaitHandle[]{closed, pulse}, 90000) == 1) {}
        } finally { SetThreadExecutionState(continuous); }
    }
}
'@
} catch { [Console]::WriteLine('compile-failed'); exit 1 }
try { [NightwirePower]::Hold() }
catch { [Console]::WriteLine('hold-failed'); exit 1 }
"""

LEASE = """
import select,sys
print('ready', flush=True)
while select.select([sys.stdin], [], [], 90)[0] and sys.stdin.readline() == 'hold\\n':
    pass
"""


def execution_state(active):
    import ctypes

    # ES_CONTINUOUS belongs to the calling thread. Acquire and release on
    # the worker event loop, without keeping the display awake.
    if not ctypes.windll.kernel32.SetThreadExecutionState(0x80000000 | int(active)):
        raise PowerFailure("Windows rejected the sleep request")


def command():
    if sys.platform == "win32":
        return "Windows", None
    if "microsoft" in platform.release().lower():
        exe = Path("/mnt/c/Windows/System32/WindowsPowerShell/v1.0/powershell.exe")
        return "Windows via WSL", [
            str(exe),
            "-NoLogo",
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            WINDOWS,
        ]
    child = [sys.executable, "-I", "-B", "-c", LEASE]
    if sys.platform == "darwin":
        return "macOS", ["/usr/bin/caffeinate", "-i", *child]
    return "Linux", [
        "/usr/bin/systemd-inhibit",
        "--no-ask-password",
        "--what=sleep",
        "--mode=block",
        "--who=Nightwire",
        "--why=Active agent work",
        *child,
    ]


class PowerFailure(Exception):
    """Only fixed, public diagnostics may be used as messages."""


def failure_reason(exc, backend):
    if isinstance(exc, PowerFailure):
        return str(exc)
    if isinstance(exc, TimeoutError):
        return "helper startup timed out"
    if isinstance(exc, FileNotFoundError):
        return "host helper missing"
    if isinstance(exc, PermissionError):
        return "host helper launch denied"
    if isinstance(exc, (BrokenPipeError, ConnectionResetError)):
        return "helper disconnected during work"
    if backend == "Windows via WSL":
        return "PowerShell did not start correctly · check WSL interop"
    return "check host power permissions"


class Power:
    def __init__(self, enabled=True):
        self.enabled = enabled
        self.backend, self.args = command()
        self.active = set()
        self.changed = asyncio.Event()
        self.holding = False
        self.failure = None

    def busy(self, key, value):
        if value:
            self.active.add(key)
        else:
            self.active.discard(key)
        self.changed.set()

    def status(self):
        if not self.enabled:
            state = "disabled"
        elif self.holding:
            state = "active"
        elif self.failure:
            state = f"unavailable · {self.failure}"
        elif self.active:
            state = "starting"
        else:
            state = "automatic · idle"
        return f"Keep awake · {state} · {self.backend} · {len(self.active)} working"

    async def probe(self):
        if self.holding:
            return "Host sleep request already active."
        try:
            await self.hold(probe=True)
        except Exception as exc:
            self.failure = failure_reason(exc, self.backend)
            return f"Sleep request rejected or unavailable · {self.failure}."
        self.failure = None
        return "Host accepted the test request. Test released."

    async def hold(self, *, probe=False):
        if self.backend == "Windows":
            execution_state(True)
            try:
                self.failure = None
                if not probe:
                    self.holding = True
                    while self.enabled and self.active:
                        self.changed.clear()
                        await self.changed.wait()
            finally:
                self.holding = False
                execution_state(False)
            return
        proc = await asyncio.create_subprocess_exec(
            *self.args,
            stdin=asyncio.subprocess.PIPE,
            stdout=asyncio.subprocess.PIPE,
            stderr=asyncio.subprocess.DEVNULL,
            cwd="/",
            start_new_session=True,
        )
        try:
            async with asyncio.timeout(12):
                while True:
                    line = await proc.stdout.readline()
                    if not line:
                        raise OSError("Power request unavailable")
                    marker = line.removeprefix(b"\xef\xbb\xbf").strip()
                    if marker == b"ready":
                        break
                    if marker == b"compile-failed":
                        raise PowerFailure("PowerShell could not compile the sleep helper")
                    if marker == b"hold-failed":
                        raise PowerFailure("Windows rejected the sleep request")
            if probe:
                return
            self.holding = True
            self.failure = None
            while self.active and self.enabled:
                self.changed.clear()
                if proc.returncode is not None:
                    raise PowerFailure("helper exited during work")
                proc.stdin.write(b"hold\n")
                await proc.stdin.drain()
                try:
                    await asyncio.wait_for(self.changed.wait(), 20)
                except TimeoutError:
                    pass
        finally:
            if not probe:
                self.holding = False
            proc.stdin.close()
            try:
                await asyncio.wait_for(proc.wait(), 3)
            except TimeoutError:
                if proc.returncode is None:
                    proc.kill()
                await proc.wait()

    async def watch(self):
        while True:
            self.changed.clear()
            if not self.active or not self.enabled:
                await self.changed.wait()
                continue
            try:
                await self.hold()
            except Exception as exc:
                reason = failure_reason(exc, self.backend)
                if reason != self.failure:
                    log.warning("Keep awake unavailable (%s · %s)", self.backend, reason)
                self.failure = reason
                try:
                    await asyncio.wait_for(self.changed.wait(), 60)
                except TimeoutError:
                    pass
