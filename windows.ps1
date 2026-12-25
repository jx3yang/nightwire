# Run from a native Windows PowerShell prompt as the account that owns Nightwire.
param(
    [Parameter(Mandatory, Position=0)]
    [ValidateSet('setup','doctor','install','start','status','stop','restart','uninstall',
                 'logs','foreground','refresh-launcher')]
    [string]$Action
)

$ErrorActionPreference = 'Stop'
$root = Join-Path $env:LOCALAPPDATA 'Nightwire'
$runtime = Join-Path $root 'runtime'
$launcher = Join-Path $runtime 'launcher'
$python = Join-Path $PSScriptRoot '.venv\Scripts\python.exe'
$account = [Security.Principal.WindowsIdentity]::GetCurrent()
$name = 'Nightwire-' + $account.User.Value

function Invoke-NightwirePython {
    & $python -X utf8 @args
    if ($LASTEXITCODE -ne 0) { throw "Nightwire command failed ($LASTEXITCODE)" }
}

function Install-NightwireLauncher {
    # Freeze the bootstrap separately from the worker and development checkout.
    Invoke-NightwirePython -c 'from nightwire.private import private_dir; import sys; [private_dir(p) for p in sys.argv[1:]]' $root $runtime $launcher (Join-Path $launcher 'nightwire')
    $files = @('nightwire/__init__.py','nightwire/paths.py','nightwire/winfiles.py',
               'nightwire/private.py','nightwire/diagnostics.py','nightwire/winjob.py',
               'releases.py','supervisor.py')
    Invoke-NightwirePython -I -c 'import sys,pathlib; [compile(pathlib.Path(p).read_bytes(),p,sys.argv[1]) for p in sys.argv[2:]]' exec @files
    foreach ($file in $files) {
        $dest = Join-Path $launcher $file
        Copy-Item -LiteralPath $file -Destination "$dest.new" -Force
        Move-Item -LiteralPath "$dest.new" -Destination $dest -Force
    }
}

function Stop-NightwireTask {
    if ((Get-ScheduledTask -TaskName $name).State -eq 'Running') {
        # Let the worker close Discord and persist interrupted jobs.
        $marker = Join-Path $runtime 'stop'
        for ($i = 0; $i -lt 30; $i++) {
            [IO.File]::WriteAllText($marker, '')
            Start-Sleep -Seconds 1
            if ((Get-ScheduledTask -TaskName $name).State -ne 'Running') { return }
        }
        Stop-ScheduledTask -TaskName $name
        if ((Get-ScheduledTask -TaskName $name).State -eq 'Running') {
            throw 'Nightwire is still stopping. Check status before restarting.'
        }
    }
}

Push-Location -LiteralPath $PSScriptRoot
try {
    switch ($Action) {
        'logs' {
            $watchLog = Join-Path $root 'logs\watchdog.log'
            if (Test-Path -LiteralPath $watchLog) { Get-Content -LiteralPath $watchLog -Tail 10 }
            Get-Content -LiteralPath (Join-Path $root 'logs\supervisor.log'),(Join-Path $root 'logs\worker.log') -Tail 60 }
        'status' {
            Get-ScheduledTask -TaskName $name | Select-Object TaskName,State,@{Name='NativeSupervisor';Expression={$_.Actions.Execute -like '*nightwire-supervisor-*.exe'}},@{Name='WatchdogRegistered';Expression={$_.Actions.Arguments -like '*windows_watch.py*'}}
            Get-ScheduledTaskInfo -TaskName $name | Select-Object LastRunTime,LastTaskResult
        }
        'stop' { Stop-NightwireTask }
        'restart' { Stop-NightwireTask; Start-ScheduledTask -TaskName $name }
        'start' { Start-ScheduledTask -TaskName $name }
        'uninstall' {
            Stop-NightwireTask
            Unregister-ScheduledTask -TaskName $name -Confirm:$false
        }
        'setup' {
            if (!(Test-Path -LiteralPath $python)) {
                python -m venv .venv
                if ($LASTEXITCODE -ne 0) { throw 'Python 3.11+ with venv is required.' }
            }
            Invoke-NightwirePython -m pip install -e .
            Invoke-NightwirePython -m nightwire setup
        }
        'doctor' { Invoke-NightwirePython -m nightwire doctor }
        default {
            if (!(Test-Path -LiteralPath (Join-Path $root 'config.toml'))) {
                throw 'Run .\windows.ps1 setup first.'
            }
            $script = Join-Path $launcher 'supervisor.py'
            if ($Action -eq 'refresh-launcher' -or !(Test-Path -LiteralPath $script)) {
                Install-NightwireLauncher
            }
            if ($Action -eq 'foreground') {
                Invoke-NightwirePython -E -s -X utf8 $script --source $PSScriptRoot
            }
            if ($Action -eq 'install') {
                $watch = Join-Path $launcher 'windows_watch.py'
                Copy-Item -LiteralPath '.\windows_watch.py' -Destination "$watch.new" -Force
                Move-Item -LiteralPath "$watch.new" -Destination $watch -Force
                $program = Join-Path $PSScriptRoot '.venv\Scripts\pythonw.exe'
                $arguments = '-E -s -X utf8 "{0}" --source "{1}"' -f $watch,$PSScriptRoot
                $run = New-ScheduledTaskAction -Execute $program -Argument $arguments -WorkingDirectory $launcher
                $logon = New-ScheduledTaskTrigger -AtLogOn -User $account.Name
                $user = New-ScheduledTaskPrincipal -UserId $account.Name -LogonType Interactive -RunLevel Limited
                $settings = New-ScheduledTaskSettingsSet -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries -MultipleInstances IgnoreNew -ExecutionTimeLimit ([TimeSpan]::Zero)
                Register-ScheduledTask -TaskName $name -Action $run -Trigger $logon -Principal $user -Settings $settings -Force
            }
        }
    }
} finally {
    Pop-Location
}
