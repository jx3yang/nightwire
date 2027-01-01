# Exercise the actual READY CLI, pairing, lock probe and launcher in a
# disposable profile. No network, gateway, machine token or scheduled task.
$ErrorActionPreference='Stop'
Add-Type -AssemblyName System.Security
$source=Split-Path -Parent $PSScriptRoot
$cli=Join-Path $source 'native\target\nightwire-ready\nightwire.exe'
$old=$env:LOCALAPPDATA
$tmp=Join-Path ([IO.Path]::GetTempPath()) ('nw-selection-'+[Guid]::NewGuid().ToString('N'))
$mesh=Join-Path $tmp 'Nightwire\mesh'
$runtime=Join-Path $tmp 'Nightwire\runtime'
$workspace=Join-Path $tmp 'Workspace fixture'
function Get-NetTCPConnection {return}
try {
    $env:LOCALAPPDATA=$tmp
    $null=New-Item -ItemType Directory -Path $mesh,$runtime,$workspace -Force
    $keyPath=Join-Path $mesh 'host.key'
    $key=[Text.Encoding]::ASCII.GetBytes(([Guid]::NewGuid().ToString('N')+[Guid]::NewGuid().ToString('N')))
    [IO.File]::WriteAllBytes($keyPath,[Security.Cryptography.ProtectedData]::Protect($key,$null,'CurrentUser'))
    $original=(Get-FileHash -LiteralPath $keyPath).Hash
    $marker=Join-Path $mesh 'unified.json'
    $lock=[IO.File]::Open((Join-Path $runtime 'supervisor.lock'),'Create','ReadWrite','ReadWrite')
    try {
        $lock.Lock(0,1)
        & (Join-Path $source 'desktop.ps1') Unify -Workspace $workspace
        if ((Get-Content -Raw -LiteralPath $marker | ConvertFrom-Json) -ne $workspace) {throw 'Incorrect workspace selection'}
        & $cli mesh disable
        if ($LASTEXITCODE -or (Test-Path -LiteralPath $marker) -or (Get-FileHash -LiteralPath $keyPath).Hash -ne $original) {throw 'Failed to undo selection or preserve pairing'}
        Write-Host 'PASS. Unified service preflight, selection, workspace and rollback kept the original pairing.'
    } finally {
        $lock.Dispose()
    }
} finally {
    $env:LOCALAPPDATA=$old
    $path=[IO.Path]::GetFullPath($tmp)
    if ([IO.Path]::GetDirectoryName($path) -eq [IO.Path]::GetTempPath().TrimEnd('\') -and
        [IO.Path]::GetFileName($path) -match '^nw-selection-[0-9a-f]{32}$') {
        Remove-Item -LiteralPath $path -Recurse -Force
    }
}