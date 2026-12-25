"""Windows-only disposable handoff test. No triggers, live profile or network."""
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import time
import uuid
import venv

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT))
from nightwire.native_task import SCRIPT

SETUP = r"""
$ErrorActionPreference='Stop'
$launcher = Join-Path $env:NW_RUNTIME 'launcher'
$expected = '-E -s -X utf8 "' + (Join-Path $launcher 'windows_watch.py') + '" --source "' + $env:NW_SOURCE + '"'
$run = New-ScheduledTaskAction -Execute (Join-Path $env:NW_SOURCE '.venv\Scripts\pythonw.exe') -Argument $expected -WorkingDirectory $launcher
$account=[Security.Principal.WindowsIdentity]::GetCurrent()
$user=New-ScheduledTaskPrincipal -UserId $account.Name -LogonType Interactive -RunLevel Limited
$settings=New-ScheduledTaskSettingsSet -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries -MultipleInstances IgnoreNew -ExecutionTimeLimit (New-TimeSpan -Minutes 2)
Register-ScheduledTask -TaskName $env:NW_TEST_TASK -Action $run -Principal $user -Settings $settings | Out-Null
Start-ScheduledTask -TaskName $env:NW_TEST_TASK
"""
WATCH = """
import msvcrt,time,os
from pathlib import Path
runtime=Path.cwd().parent
with open(runtime/'supervisor.lock','a+b') as f:
    msvcrt.locking(f.fileno(),msvcrt.LK_NBLCK,1)
    (runtime/'locked').touch()
    for _ in range(450):
        if (runtime/'release').exists(): break
        time.sleep(.1)
"""
WORKER = """
from pathlib import Path
import time,os
assert os.environ['NIGHTWIRE_NATIVE_SUPERVISOR']=='1'
d=Path(os.environ['NIGHTWIRE_CONTROL'])
(d/'ready').touch()
while not (d/'accepted').exists(): time.sleep(.1)
Path(os.environ['NIGHTWIRE_SOURCE'],'success').touch()
"""


def main():
    with tempfile.TemporaryDirectory() as tmp:
        source = Path(tmp)
        runtime = source / "runtime"
        launcher = runtime / "launcher"
        launcher.mkdir(parents=True)
        (launcher / "windows_watch.py").write_text(WATCH)
        venv.EnvBuilder().create(source / ".venv")
        release = runtime / "releases/test"
        venv.EnvBuilder().create(release / ".venv")
        (release / "nightwire").mkdir()
        (release / "nightwire/__main__.py").write_text(WORKER)
        (runtime / "state.json").write_text(json.dumps(dict(current="test", previous=None)))
        config = source / "config.toml"
        config.touch()
        nonce = uuid.uuid4().hex
        (runtime / "transfer.request").write_text(nonce)
        env = dict(os.environ, NW_SOURCE=tmp, NW_ACK=str(runtime / "transfer.ack"),
                   NW_RUNTIME=str(runtime), NW_CONFIG=str(config), NW_NONCE=nonce,
                   NW_TEST_TASK="NightwireTrial-" + nonce,
                   NW_EXE=str(ROOT / "native/target/release/nightwire-supervisor.exe"))

        def ps(code):
            subprocess.run(["powershell.exe", "-NoProfile", "-NonInteractive", "-Command", code],
                           env=env, check=True, creationflags=subprocess.CREATE_NO_WINDOW)

        def wait(path):
            for _ in range(150):
                if path.exists():
                    return
                time.sleep(.1)
            raise RuntimeError(path.name)

        try:
            ps(SETUP)
            wait(runtime / "locked")
            script = SCRIPT.replace("'Nightwire-' + [Security.Principal.WindowsIdentity]::GetCurrent().User.Value",
                                    "$env:NW_TEST_TASK")
            assert "'Nightwire-'" not in script and "$name = $env:NW_TEST_TASK" in script
            ps(script)
            assert (runtime / "transfer.ack").read_text() == nonce
            (runtime / "release").touch()
            wait(source / "success")
            print("Disposable task transferred its profile lock and accepted the replacement.")
        finally:
            ps("Stop-ScheduledTask -TaskName $env:NW_TEST_TASK -ErrorAction SilentlyContinue; "
               "Unregister-ScheduledTask -TaskName $env:NW_TEST_TASK -Confirm:$false -ErrorAction SilentlyContinue")
            time.sleep(1)


if __name__ == "__main__":
    main()
