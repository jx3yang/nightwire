"""Hand the existing logon task to a verified supervisor after Discord accepts an update."""
import hashlib
import os
from pathlib import Path
import secrets
import subprocess

from .native_boot import CACHE, publish

SCRIPT = r"""
$ErrorActionPreference = 'Stop'
$name = 'Nightwire-' + [Security.Principal.WindowsIdentity]::GetCurrent().User.Value
$old = Get-ScheduledTask -TaskPath '\' -TaskName $name
$runtime = $env:NW_RUNTIME
$launcher = Join-Path $runtime 'launcher'
$expected = '-E -s -X utf8 "' + (Join-Path $launcher 'windows_watch.py') + '" --source "' + $env:NW_SOURCE + '"'
if ($old.Actions.Count -ne 1 -or $old.Actions[0].Arguments -ne $expected -or
    $old.Actions[0].Execute -ne (Join-Path $env:NW_SOURCE '.venv\Scripts\pythonw.exe') -or
    $old.State -ne 'Running' -or $old.Principal.RunLevel -ne 'Limited') { exit 2 }
$argsText = '--config "' + $env:NW_CONFIG + '" --source "' + $env:NW_SOURCE + '"'
$action = New-ScheduledTaskAction -Execute $env:NW_EXE -Argument $argsText -WorkingDirectory $launcher
$settings = (Get-ScheduledTask -TaskPath '\' -TaskName $name).Settings
$settings.MultipleInstances = 'Parallel'
$settings.RestartInterval = 'PT1M'
$settings.RestartCount = 3
try {
    Set-ScheduledTask -TaskPath '\' -TaskName $name -Action $action -Settings $settings | Out-Null
    Start-ScheduledTask -TaskPath '\' -TaskName $name
    for ($i=0; $i -lt 100; $i++) {
        Start-Sleep -Milliseconds 150
        if ((Test-Path -LiteralPath $env:NW_ACK) -and
            [IO.File]::ReadAllText($env:NW_ACK) -eq $env:NW_NONCE) { exit 0 }
    }
    throw 'No supervisor acknowledgment.'
} catch {
    Set-ScheduledTask -TaskPath '\' -TaskName $name -Action $old.Actions -Settings $old.Settings | Out-Null
    exit 1
}
"""


def transfer(config, source):
    from .native_build import SUPERVISOR_SHA256 as pin

    home = Path(os.environ["LOCALAPPDATA"]) / "Nightwire"
    if config != home / "config.toml" or not source.is_absolute():
        return "legacy"
    runtime = home / "runtime"
    data = (source / CACHE / f"{pin}.exe").read_bytes()
    if hashlib.sha256(data).hexdigest() != pin:
        raise ValueError("Supervisor cache mismatch")
    exe = runtime / "launcher" / f"nightwire-supervisor-{pin[:16]}.exe"
    publish(exe, data)
    nonce = secrets.token_hex(16)
    ack = runtime / "transfer.ack"
    signal = runtime / "transfer.request"
    ack.unlink(missing_ok=True)
    publish(signal, nonce.encode())
    try:
        shell = Path(os.environ["SystemRoot"]) / "System32/WindowsPowerShell/v1.0/powershell.exe"
        result = subprocess.run(
            [str(shell), "-NoProfile", "-NonInteractive", "-Command", SCRIPT],
            creationflags=subprocess.CREATE_NO_WINDOW, stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL, stdin=subprocess.DEVNULL,
            env=dict(os.environ, NW_SOURCE=str(source), NW_RUNTIME=str(runtime),
                     NW_EXE=str(exe), NW_CONFIG=str(config), NW_NONCE=nonce, NW_ACK=str(ack)),
        )
        if result.returncode == 0 and ack.read_text() == nonce:
            return "ready"
        return "legacy"
    finally:
        signal.unlink(missing_ok=True)
        ack.unlink(missing_ok=True)
