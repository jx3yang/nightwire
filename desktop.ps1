# Owner-operated native backend. No service, scheduled task or Discord restart.
[CmdletBinding()]
param(
    [Parameter(Position=0)]
    [ValidateSet('Start','Update','Rollback','Status')]
    [string]$Action='Status',
    [ValidateSet('workspace','linked','full-host')]
    [string]$Mode='workspace',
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
