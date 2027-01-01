# Owner-operated backend. Unify retires only a verified idle desktop host.
[CmdletBinding()]
param(
    [Parameter(Position=0)]
    [ValidateSet('Start','Update','Rollback','Status','Unify','Restart','GitHub','DiscordOff','DiscordOn')]
    [string]$Action='Status',
    [ValidateSet('workspace','linked','full-host')]
    [string]$Mode='full-host',
    [string]$Workspace
)
$ErrorActionPreference='Stop'
if (!$Workspace) {$Workspace=Split-Path -Parent $PSScriptRoot}
$profileDir=Join-Path $env:LOCALAPPDATA 'Nightwire\mesh'
$runtime=Join-Path $profileDir 'runtime'
$status=Join-Path $runtime 'state.json'
$ready=Join-Path $PSScriptRoot 'native\target\nightwire-ready'
$nonce=[Guid]::NewGuid().ToString('N')
function Read-DesktopState {
    if (Test-Path -LiteralPath $status) { Get-Content -LiteralPath $status -Raw | ConvertFrom-Json }
}
function Get-DesktopSupervisor($state) {
    if (!$state -or !$state.supervisor) {return}
    $p=Get-CimInstance Win32_Process -Filter "ProcessId=$([int]$state.supervisor)"
    if ($p -and $p.Name -eq 'nightwire-supervisor.exe' -and $p.CommandLine -like '* --desktop *' -and
        $p.SessionId -eq [Diagnostics.Process]::GetCurrentProcess().SessionId -and
        $p.ExecutablePath.StartsWith($runtime+'\',[StringComparison]::OrdinalIgnoreCase)) {return $p}
}
$state=Read-DesktopState
$owner=Get-DesktopSupervisor $state
$selected=Join-Path $profileDir 'unified.json'
$cli=Join-Path $ready 'nightwire.exe'
$primary = Test-Path -LiteralPath (Join-Path $profileDir 'primary.json')
if ($Action -in 'DiscordOn','DiscordOff') {
    if (!$primary -or !$owner) { throw 'Start the unified desktop host first.' }
    $flag=Join-Path $runtime 'discord.off'
    $wanted=if ($Action -eq 'DiscordOff') {'off'} else {'on'}
    $current=& $cli mesh status
    if ($LASTEXITCODE -or !($current -match '^Discord client (on|off)$')) {
        throw 'Update the Session API first.'
    }
    if ($wanted -eq 'off') {
        [IO.File]::WriteAllBytes($flag,[byte[]]@())
    } elseif (Test-Path -LiteralPath $flag) {
        Remove-Item -LiteralPath $flag
    }
    for ($i=0;$i -lt 20;$i++) {
        $stateLines=& $cli mesh status
        if (!$LASTEXITCODE -and ($stateLines -contains "Discord client $wanted")) {
            Write-Host "Discord client $wanted"
            return
        }
        Start-Sleep -Milliseconds 300
    }
    throw 'Discord preference saved. Check desktop.cmd Status for activation.'
}
if ($primary -and !$PSBoundParameters.ContainsKey('Mode')) { $Mode='linked' }
if ($primary -and $Action -eq 'Unify') {throw 'Desktop already owns Discord. No migration required.'}
if ($primary -and $Action -eq 'Status'){
    & $cli mesh status
    if ($LASTEXITCODE) {throw 'Desktop Session API unavailable.'}
}
if (Test-Path -LiteralPath $selected) {
    if ($Action -in 'Status','Unify') {
        & $cli mesh status
        if ($LASTEXITCODE -ne 0) {throw 'Unified mode selected but not online. Run /update source:local in Discord. To undo selection before activation, use nightwire.exe mesh disable.'}
        return
    }
    throw 'Unified mode selected. Use /update source:local or /rollback in Discord. No desktop supervisor needed.'
}
if ($Action -eq 'Unify') {
    $cwd=(Get-Item -LiteralPath $Workspace -ErrorAction Stop).FullName
    if (!(Test-Path -LiteralPath $cwd -PathType Container)) {throw 'Workspace directory required.'}
    $report=Get-Content -LiteralPath (Join-Path $ready 'status.json') -Raw | ConvertFrom-Json
    if ($report.state -ne 'ready' -or (Get-FileHash -LiteralPath $cli).Hash -ne $report.binaries.'nightwire.exe') {throw 'Run .\build.cmd first.'}
    if (Test-Path -LiteralPath (Join-Path $profileDir 'discord.enabled')) {throw 'Disable the legacy endpoint before unifying.'}
    if (!(Test-Path -LiteralPath (Join-Path $profileDir 'host.key'))) {throw 'Run nightwire mesh init first.'}
    & $cli mesh check-unify
    if ($LASTEXITCODE -ne 0) {throw 'Unified preflight failed. Nothing stopped.'}
    if ($owner) {
        & (Join-Path $PSScriptRoot 'scripts\retire-desktop.ps1') -OwnerProcess $owner -Runtime $runtime -Release $state.current
        # Job closure can briefly outlive its supervisor process.
        $end=[DateTime]::UtcNow.AddSeconds(5)
        while (Get-NetTCPConnection -State Listen -LocalPort 8420 -ErrorAction SilentlyContinue) {
            if ([DateTime]::UtcNow -ge $end) {throw 'Port 8420 still occupied. Check Status before retrying.'}
            Start-Sleep -Milliseconds 100
        }
    } elseif (Get-NetTCPConnection -State Listen -LocalPort 8420 -ErrorAction SilentlyContinue) {
        throw 'Another listener owns port 8420. No changes made.'
    }
    & $cli mesh unify $cwd
    if ($LASTEXITCODE -ne 0) {throw 'Unified mode could not be selected. Check pairing and workspace.'}
    Write-Host 'Next, run /update source:local in Discord. Then check .\desktop.cmd Status.'
    return
}
if ($Action -eq 'Status') {
    if ($owner) { $state | Select-Object phase,current,previous,supervisor }
    elseif (Get-NetTCPConnection -State Listen -LocalPort 8420 -ErrorAction SilentlyContinue) {
        Write-Host 'No desktop supervisor detected. Port 8420 already has a listener. Check the existing host before starting another.'
    } else {
        Write-Host 'Desktop host offline. Use .\desktop.cmd Start with your usual mode and workspace.'
    }
    return
}
if ($Action -eq 'Start') {
    if ($owner) {throw 'Desktop supervisor already running. Use Update.'}
    if (Get-NetTCPConnection -State Listen -LocalPort 8420 -ErrorAction SilentlyContinue) {
        throw 'Port 8420 is in use. Leave any existing standalone host running until its turns finish.'
    }
    if (!(Test-Path -LiteralPath (Join-Path $profileDir 'host.key'))) {throw 'Run nightwire mesh init first.'}
    $report=Get-Content -LiteralPath (Join-Path $ready 'status.json') -Raw | ConvertFrom-Json
    $hash=$report.binaries.'nightwire-supervisor.exe'
    if ($report.state -ne 'ready' -or $hash -notmatch '^[a-f0-9]{64}$') {throw 'Run .\build.cmd first.'}
    $dir=Join-Path $runtime $hash
    $null=New-Item -ItemType Directory -Force -Path $dir
    $exe=Join-Path $dir 'nightwire-supervisor.exe'
    if (!(Test-Path -LiteralPath $exe)) {Copy-Item -LiteralPath (Join-Path $ready 'nightwire-supervisor.exe') -Destination $exe}
    if ((Get-FileHash -LiteralPath $exe).Hash -ne $hash) {throw 'Supervisor hash mismatch.'}
    $cwd=(Get-Item -LiteralPath $Workspace -ErrorAction Stop).FullName
    # ValidateSet also checks reassignment. Keep the CLI spelling separate.
    $modeArgument = if ($Mode -eq 'workspace') {'workspace'} else {'--' + $Mode.ToLowerInvariant()}
    $windows=(New-Object -ComObject Shell.Application).Windows()
    $location=[object]0
    $root=[object]0
    $desktopHwnd=0
    $desktop=$windows.FindWindowSW([ref]$location,[ref]$root,8,[ref]$desktopHwnd,1)
    $explorerApp=$desktop.Document.Application
    if (!$explorerApp) {throw 'Interactive Explorer desktop unavailable.'}
    $arguments='--desktop "'+$PSScriptRoot+'" '+$modeArgument+' 127.0.0.1:8420 '+$nonce
    $explorerApp.ShellExecute($exe,$arguments,$cwd,'open',0)
} else {
    if (!$owner) {throw 'Start the desktop supervisor first.'}
    if ($primary) {
        $listener=Get-NetTCPConnection -LocalPort 8420 -LocalAddress 127.0.0.1 -State Listen
        $gate=@(Get-ChildItem -LiteralPath $runtime -Directory -Filter 'boot-*' | Where-Object {
            $path=Join-Path $_.FullName 'primary.ready'
            (Test-Path -LiteralPath $path) -and [IO.File]::ReadAllText($path) -eq [string]$listener.OwningProcess
        })
        if ($gate.Count -eq 1) {
            $swap=Join-Path $gate[0].FullName 'prepare-swap'
            $ack=Join-Path $gate[0].FullName 'swap-ready'
            $null=New-Item -ItemType File -Path $swap
            $limit=[DateTime]::UtcNow.AddSeconds(120)
            while (!(Test-Path -LiteralPath $ack)) {
                if ([DateTime]::UtcNow -gt $limit) {
                    Remove-Item -LiteralPath $swap -ErrorAction SilentlyContinue
                    throw 'Handoff unavailable. The desktop API has been left running.'
                }
                Start-Sleep -Milliseconds 150
            }
        } elseif ($gate.Count -gt 1) {throw 'Ambiguous desktop handoff.'}
    }
    $file=Join-Path $runtime "request-$nonce.tmp"
    $body=@{action=$Action.ToLowerInvariant();nonce=$nonce}|ConvertTo-Json -Compress
    [IO.File]::WriteAllText($file,$body)
    [IO.File]::Move($file,(Join-Path $runtime 'request.json'))
}
$until=[DateTime]::UtcNow.AddSeconds(205)
do {
    Start-Sleep -Milliseconds 300
    $state=Read-DesktopState
    if ($state.receipt -ne $nonce -or $state.phase -in 'starting','switching') {continue}
    if ($state.phase -ne 'online' -and $swap) {Remove-Item -LiteralPath $swap -ErrorAction SilentlyContinue}
    if ($state.phase -ne 'online') {throw "Desktop operation ended with $($state.phase). Check desktop.ps1 Status and the supervisor log."}
    $owner=Get-DesktopSupervisor $state
    $socket=Get-NetTCPConnection -State Listen -LocalAddress '127.0.0.1' -LocalPort 8420
    $api=Get-CimInstance Win32_Process -Filter "ProcessId=$($socket.OwningProcess)"
    if (!$owner -or $api.ParentProcessId -ne $owner.ProcessId -or
        $api.ExecutablePath -ne (Join-Path $runtime "releases\$($state.current)\nightwire.exe")) {throw 'Could not verify desktop API ownership.'}
    if ($Action -eq 'Start' -and (Get-Process -Id $owner.ParentProcessId).Name -ne 'explorer') {throw 'Could not verify Explorer launch.'}
    Write-Host "Desktop API online ($($state.current)). Press Ctrl+Shift+R in the client to load the latest UI."
    return
} while ([DateTime]::UtcNow -lt $until)
throw 'No activation receipt. Check desktop.ps1 Status before retrying.'
