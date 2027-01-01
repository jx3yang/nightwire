# Owner-operated migration. Keep the desktop job handles alive throughout.
[CmdletBinding()]
param([switch]$Apply, [string]$Workspace)
$ErrorActionPreference='Stop'
$root=Split-Path -Parent $PSScriptRoot
if (!$Workspace) {$Workspace=Split-Path -Parent $root}
Set-Location -LiteralPath $root
$profileDir=Join-Path $env:LOCALAPPDATA 'Nightwire\mesh'
$runtime=Join-Path $profileDir 'runtime'
$legacy=Join-Path $env:LOCALAPPDATA 'Nightwire\runtime'
$selected=Join-Path $profileDir 'primary.json'
$ready=Join-Path $root 'native\target\nightwire-ready'
$cli=Join-Path $ready 'nightwire.exe'
$supervisor=Join-Path $ready 'nightwire-supervisor.exe'
$taskName='Nightwire-'+[Security.Principal.WindowsIdentity]::GetCurrent().User.Value
$task=Get-ScheduledTask -TaskName $taskName -TaskPath '\'
$state=Get-Content -Raw -LiteralPath (Join-Path $runtime 'state.json') | ConvertFrom-Json
$owner=Get-CimInstance Win32_Process -Filter "ProcessId=$([int]$state.supervisor)"
if (Test-Path -LiteralPath $selected) {& .\desktop.ps1 Status;return}
if (!$owner -or $owner.Name -ne 'nightwire-supervisor.exe' -or
    !$owner.ExecutablePath.StartsWith($runtime+'\',[StringComparison]::OrdinalIgnoreCase) -or
    $owner.CommandLine -notlike "* --desktop *$root* --linked 127.0.0.1:8420 *" -or
    $owner.SessionId -ne [Diagnostics.Process]::GetCurrentProcess().SessionId) {throw 'Expected the running linked desktop supervisor for this checkout.'}
if ($task.Actions.Count -ne 1 -or !$task.Actions[0].Execute.StartsWith($legacy+'\launcher\nightwire-supervisor-',[StringComparison]::OrdinalIgnoreCase) -or
    $task.Actions[0].WorkingDirectory -ne $root -or $task.State -ne 'Running') {throw 'Unexpected legacy startup task.'}
$old=Get-CimInstance Win32_Process | Where-Object ExecutablePath -eq $task.Actions[0].Execute
if (@($old).Count -ne 1){throw 'Could not verify the old supervisor.'}
function Confirm-DiscordIdle {
    $children=@(Get-CimInstance Win32_Process -Filter "ParentProcessId=$($old.ProcessId)")
    if ($children.Count -ne 1 -or $children[0].Name -ne 'nightwire.exe' -or
        !$children[0].ExecutablePath.StartsWith($legacy+'\releases\',[StringComparison]::OrdinalIgnoreCase) -or
        $children[0].CommandLine -notmatch ' --config ') {throw 'Discord still owns work. No change to desktop turns.'}
    $pending=Get-ChildItem -LiteralPath (Join-Path $legacy 'runners') -Directory |
        Where-Object { $_.Name -match '^[0-9a-f]{32}$' -and !(Test-Path -LiteralPath (Join-Path $_.FullName 'consumed')) }
    if ($pending){throw 'Unconsumed Discord work. Retry after it is delivered.'}
}
function Confirm-Components {
    $until=[DateTime]::UtcNow.AddSeconds(78)
    do {
        $roles=@(foreach($d in Get-ChildItem -LiteralPath (Join-Path $runtime 'runners') -Directory){
            if ((Test-Path -LiteralPath (Join-Path $d.FullName 'online')) -and !(Test-Path -LiteralPath (Join-Path $d.FullName 'exited'))){
                [IO.File]::ReadAllText((Join-Path $d.FullName 'component'))
            }
        })
        if ($roles -contains 'discord' -and $roles -contains 'scheduler') {return}
        Start-Sleep -Seconds 1
    }while([DateTime]::UtcNow -lt $until)
    throw 'Component readiness not confirmed.'
}
Confirm-DiscordIdle
$verification=Start-Process -FilePath $supervisor -ArgumentList @('--check-ready', ('"'+$root+'"')) -WindowStyle Hidden -Wait -PassThru
if ($verification.ExitCode -ne 0){throw 'Run build.cmd first.'}
& $cli mesh prepare-primary
if ($LASTEXITCODE){throw 'Gateway, pairing or channel preflight failed.'}
$hash=(Get-FileHash -LiteralPath $supervisor).Hash.ToLowerInvariant()
$dir=Join-Path $runtime $hash
$null=New-Item -ItemType Directory -Force -Path $dir
$exe=Join-Path $dir 'nightwire-supervisor.exe'
if (!(Test-Path -LiteralPath $exe)){[IO.File]::Copy($supervisor,$exe)}
if ((Get-FileHash -LiteralPath $exe).Hash -ne $hash){throw 'Supervisor copy mismatch.'}
$xml=Export-ScheduledTask -TaskName $taskName -TaskPath '\'
$backup=Join-Path $profileDir 'discord-startup.xml'
if (!(Test-Path -LiteralPath $backup)){[IO.File]::WriteAllText($backup,$xml,[Text.Encoding]::Unicode)}
[xml]$next=$xml
$action=$next.Task.Actions.Exec
$action.Command=[string]$exe
$action.WorkingDirectory=[string](Get-Item -LiteralPath $Workspace).FullName
$action.Arguments='--desktop "'+$root+'" --linked 127.0.0.1:8420 '+[Guid]::NewGuid().ToString('N')
if (!$Apply){
    # Check actual Task Scheduler permissions with an inert, disabled task.
    $enabled=$next.Task.Settings.SelectSingleNode("*[local-name()='Enabled']")
    if (!$enabled){$enabled=$next.CreateElement('Enabled',$next.DocumentElement.NamespaceURI);$null=$next.Task.Settings.AppendChild($enabled)}
    $enabled.InnerText='false'
    $test='Nightwire-Preflight-'+[Guid]::NewGuid().ToString('N')
    try{
        $null=Register-ScheduledTask -TaskName $test -Xml $next.OuterXml
        if ((Get-ScheduledTask -TaskName $test).State -ne 'Disabled'){throw 'Startup rehearsal failed'}
    }finally{
        if(Get-ScheduledTask -TaskName $test -ErrorAction SilentlyContinue){Unregister-ScheduledTask -TaskName $test -Confirm:$false}
    }
    Write-Host 'Startup registration, READY release, credentials and idle Discord preflight passed.'
    return
}
# First verify the new API against the existing launcher with Discord untouched.
& .\desktop.ps1 Update
Confirm-DiscordIdle
$registered=$false
try {
    & $cli stop
    if($LASTEXITCODE){throw 'Old supervisor did not release its lock.'}
    if(Get-Process -Id $old.ProcessId -ErrorAction SilentlyContinue){throw 'Old supervisor still running.'}
    [IO.File]::Move((Join-Path $profileDir 'primary.pending'),$selected)
    & .\desktop.ps1 Update
    & $cli mesh status
    if($LASTEXITCODE){throw 'Primary API not responding.'}
    Confirm-Components
    $registered=$true
    $null=Register-ScheduledTask -TaskName $taskName -TaskPath '\' -Xml $next.OuterXml -Force
    $installed=Get-ScheduledTask -TaskName $taskName -TaskPath '\'
    if ($installed.Actions[0].Execute -ne $exe -or $installed.Actions[0].Arguments -ne $action.Arguments -or
        $installed.State -eq 'Disabled' -or $installed.Triggers.CimClass.CimClassName -notcontains 'MSFT_TaskLogonTrigger'){
        throw 'Logon action did not match.'
    }
    $now=Get-Content -Raw -LiteralPath (Join-Path $runtime 'state.json')|ConvertFrom-Json
    if($now.supervisor -ne $owner.ProcessId){throw 'Desktop supervisor changed unexpectedly.'}
    Write-Host 'Desktop supervisor preserved. Session API, Discord and scheduler online. Logon task verified.'
} catch {
    $failure=$_
    if ($registered){$null=Register-ScheduledTask -TaskName $taskName -TaskPath '\' -Xml $xml -Force}
    if(Test-Path -LiteralPath $selected){
        # Never revert a live linked turn or start two gateways.
        $turns=Get-ChildItem -LiteralPath (Join-Path $runtime 'runners') -Directory |
            Where-Object {Test-Path -LiteralPath (Join-Path $_.FullName 'turn.json')}
        if ($turns){throw "Live linked work now exists. Keeping primary online. $failure"}
        [IO.File]::Move($selected,(Join-Path $profileDir 'primary.pending'))
        foreach($d in Get-ChildItem -LiteralPath (Join-Path $runtime 'runners') -Directory){
            if(Test-Path -LiteralPath (Join-Path $d.FullName 'component')){
                $null=New-Item -ItemType File -Force -Path (Join-Path $d.FullName 'kill')
            }
        }
        & .\desktop.ps1 Update
    }
    if(!(Get-Process -Id $old.ProcessId -ErrorAction SilentlyContinue)){Start-ScheduledTask -TaskName $taskName}
    throw $failure
}
