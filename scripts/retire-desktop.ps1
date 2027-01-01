# One-time transition from the original standalone supervisor. It has a
# cooperative write drain but no exit command. Never stop the Windows service.
[CmdletBinding()]
param(
    [Parameter(Mandatory)]$OwnerProcess,
    [Parameter(Mandatory)][string]$Runtime,
    [Parameter(Mandatory)][string]$Release
)
$ErrorActionPreference='Stop'
$ownerId=[int]$OwnerProcess.ProcessId
$root=Join-Path $env:LOCALAPPDATA 'Nightwire\mesh\runtime'
if ($Runtime -ne $root -or $Release -notmatch '^desktop-[a-zA-Z0-9_-]+$') {throw 'Unexpected desktop runtime.'}
$exe=Join-Path $root "releases\$Release\nightwire.exe"
function Confirm-IdleDesktop {
    $parent=Get-CimInstance Win32_Process -Filter "ProcessId=$ownerId"
    if (!$parent -or $parent.Name -ne 'nightwire-supervisor.exe' -or
        $parent.CreationDate -ne $OwnerProcess.CreationDate -or
        $parent.SessionId -ne [Diagnostics.Process]::GetCurrentProcess().SessionId -or
        !$parent.ExecutablePath.StartsWith($root+'\',[StringComparison]::OrdinalIgnoreCase) -or
        $parent.CommandLine -notlike '* --desktop * --linked 127.0.0.1:8420 *') {
        throw 'Could not verify the linked desktop supervisor. Leave it running.'
    }
    $children=@(Get-CimInstance Win32_Process -Filter "ParentProcessId=$ownerId")
    $listen=Get-NetTCPConnection -State Listen -LocalAddress 127.0.0.1 -LocalPort 8420
    if ($children.Count -ne 1 -or $children[0].ExecutablePath -ne $exe -or
        $children[0].ProcessId -ne $listen.OwningProcess -or
        $children[0].CommandLine -notlike '* mesh serve --linked*') {
        throw 'Desktop still has active processes or is switching. Retry Unify when desktop turns finish.'
    }
    $pending=Get-ChildItem -LiteralPath (Join-Path $root 'runners') -Directory -Force |
        Where-Object { $_.Name -match '^[0-9a-f]{32}$' -and !(Test-Path -LiteralPath (Join-Path $_.FullName 'consumed')) }
    if ($pending -or (Test-Path -LiteralPath (Join-Path $root 'request.json'))) {
        throw 'Desktop has pending work. Retry Unify when idle.'
    }
}
Confirm-IdleDesktop
$boot=@(Get-ChildItem -LiteralPath $root -Directory -Filter 'boot-*' |
    Where-Object { Test-Path -LiteralPath (Join-Path $_.FullName 'ready') })
if ($boot.Count -ne 1) {throw 'Cannot identify a unique desktop control directory.'}
$gate=$boot[0].FullName
$supervisor=Get-Process -Id $ownerId
$null=$supervisor.Handle
$drain=Join-Path $gate 'drain'
$ack=Join-Path $gate 'drained'
if (Test-Path -LiteralPath $ack) {throw 'Existing handoff. Check desktop status.'}
$null=New-Item -ItemType File -Path $drain
$until=[DateTime]::UtcNow.AddSeconds(6)
while (!(Test-Path -LiteralPath $ack) -and [DateTime]::UtcNow -lt $until) {Start-Sleep -Milliseconds 80}
try {
    if (!(Test-Path -LiteralPath $ack)) {throw 'Desktop did not acknowledge the drain.'}
    # The API acknowledged under its SQLite write mutex. Recheck for a turn
    # committed between the preflight and drain before touching this PID.
    Confirm-IdleDesktop
    if ($supervisor.HasExited) {throw 'Desktop supervisor changed.'}
} catch {
    Write-Warning 'Retirement cancelled. Reloading the API to reopen intake. Runners stay alive.'
    & (Join-Path (Split-Path -Parent $PSScriptRoot) 'desktop.ps1') Update
    throw
}
$supervisor.Kill()
if (!$supervisor.WaitForExit(5000)) {throw 'Desktop supervisor did not exit.'}
Write-Host 'Idle standalone desktop supervisor retired.'