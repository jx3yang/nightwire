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
[NightwirePower]::Hold()
"""

LEASE = """
import select,sys
print('ready', flush=True)
while select.select([sys.stdin], [], [], 90)[0] and sys.stdin.readline() == 'hold\\n':
    pass
"""


def command():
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


class Power:
    def __init__(self, enabled=True):
        self.enabled = enabled
        self.backend, self.args = command()
        self.active = set()
        self.changed = asyncio.Event()
        self.holding = False
        self.failed = False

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
        elif self.failed:
            state = "unavailable · check host permissions"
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
        except Exception:
            self.failed = True
            return "Host rejected the sleep request. Check WSL interop or host power permissions."
        self.failed = False
        return "Host accepted the test request. Test released."

    async def hold(self, *, probe=False):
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
                if (await proc.stdout.readline()).strip() != b"ready":
                    raise OSError("Power request unavailable")
            if probe:
                return
            self.holding = True
            self.failed = False
            while self.active and self.enabled:
                self.changed.clear()
                if proc.returncode is not None:
                    raise OSError("Power helper exited")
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
                if not self.failed:
                    log.warning("Keep awake unavailable (%s)", type(exc).__name__)
                self.failed = True
                try:
                    await asyncio.wait_for(self.changed.wait(), 60)
                except TimeoutError:
                    pass
