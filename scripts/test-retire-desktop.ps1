# A fake owner, process table, gate and executable. Never enumerate real processes.
$ErrorActionPreference='Stop'
$previousProfile=$env:LOCALAPPDATA
$base=Join-Path ([IO.Path]::GetTempPath()) ('nw-unify-'+[Guid]::NewGuid().ToString('N'))
$env:LOCALAPPDATA=$base
$runtime=Join-Path $base 'Nightwire\mesh\runtime'
$gate=Join-Path $runtime 'boot-test'
$release='desktop-fake'
$parent=[pscustomobject]@{
    ProcessId=47;CreationDate=42;Name='nightwire-supervisor.exe'
    CommandLine='example --desktop "C:\Projects\nightwire" --linked 127.0.0.1:8420 fake'
    SessionId=[Diagnostics.Process]::GetCurrentProcess().SessionId
    ExecutablePath=(Join-Path $runtime 'fake\nightwire-supervisor.exe')
}
$api=[pscustomobject]@{ProcessId=48;CommandLine='example mesh serve --linked';ExecutablePath=(Join-Path $runtime "releases\$release\nightwire.exe")}
$fake=[pscustomobject]@{HasExited=$false;Handle=1}
$fake | Add-Member ScriptMethod Kill { $this.HasExited=$true }
$fake | Add-Member ScriptMethod WaitForExit { return $this.HasExited }
function Get-Process {param($Id) if($Id -ne 47){throw 'Wrong PID'};return $fake}
function Get-CimInstance {
    param($ClassName,$Filter)
    if ($Filter -eq 'ProcessId=47') {return $parent}
    if ($Filter -ne 'ParentProcessId=47'){throw 'Wrong process query'}
    $api
    if ($busy -or ($race -and [IO.File]::Exists((Join-Path $gate 'drain')))) {[pscustomobject]@{ProcessId=49}}
}
function Get-NetTCPConnection {return [pscustomobject]@{OwningProcess=48}}
function Test-Path {
    param($LiteralPath)
    if ($LiteralPath -eq (Join-Path $gate 'drained')) {return [IO.File]::Exists((Join-Path $gate 'drain'))}
    return Microsoft.PowerShell.Management\Test-Path -LiteralPath $LiteralPath
}
try {
    $null=New-Item -ItemType Directory -Path $gate,(Join-Path $runtime 'runners'),(Join-Path $base 'scripts') -Force
    $null=New-Item -ItemType File -Path (Join-Path $gate 'ready')
    $test=Join-Path $base 'scripts\retire-desktop.ps1'
    Copy-Item -LiteralPath (Join-Path $PSScriptRoot 'retire-desktop.ps1') -Destination $test
    [IO.File]::WriteAllText((Join-Path $base 'desktop.ps1'),'if($args[0] -ne "Update"){throw "Expected Update"};[IO.File]::WriteAllText((Join-Path $PSScriptRoot "reload"),"ok")')
    foreach($case in 'busy','race','idle'){
        $busy=$case -eq 'busy'
        $race=$case -eq 'race'
        try {
            & $test -OwnerProcess $parent -Runtime $runtime -Release $release
            if ($case -ne 'idle') {throw 'Unexpected retirement'}
        } catch {
            if ($case -eq 'idle' -or $_.Exception.Message -notlike 'Desktop still has active*') {throw}
            if ($fake.HasExited){throw 'Interrupted the active fixture'}
            if ($race) {
                if (![IO.File]::Exists((Join-Path $base 'reload'))){throw 'API did not reopen'}
                Remove-Item -LiteralPath (Join-Path $gate 'drain')
            } elseif ([IO.File]::Exists((Join-Path $gate 'drain'))) {throw 'Drained an active host'}
        }
    }
    if (!$fake.HasExited) {throw 'Idle fixture still running'}
    Write-Host 'PASS. Busy and raced turns survived. Only the idle fixture was retired.'
} finally {
    $env:LOCALAPPDATA=$previousProfile
    $path=[IO.Path]::GetFullPath($base)
    if ([IO.Path]::GetDirectoryName($path) -eq [IO.Path]::GetTempPath().TrimEnd('\') -and
        [IO.Path]::GetFileName($path) -match '^nw-unify-[0-9a-f]{32}$') {
        Remove-Item -LiteralPath $path -Recurse -Force
    }
}