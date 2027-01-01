# Exercise the real PowerShell parameter binding and launch path without
# starting Explorer, using real pairing data, or binding the desktop port.
$ErrorActionPreference = 'Stop'
$source = Split-Path -Parent $PSScriptRoot
$savedProfile = $env:LOCALAPPDATA
$temp = Join-Path ([IO.Path]::GetTempPath()) ('nightwire-launch-' + [Guid]::NewGuid().ToString('N'))
$checkout = Join-Path $temp 'Checkout with spaces'
$bin = Join-Path $checkout 'native\target\nightwire-ready'
$mesh = Join-Path $temp 'Nightwire\mesh'

function Get-NetTCPConnection { return }
function New-Object {
    param([string]$ComObject)
    if ($ComObject -ne 'Shell.Application') {throw 'Unexpected COM object'}
    $stub = [pscustomobject]@{ Launch = $null }
    $stub | Add-Member ScriptMethod Windows { return $this }
    $stub | Add-Member ScriptMethod FindWindowSW {
        return [pscustomobject]@{ Document = [pscustomobject]@{ Application = $this } }
    }
    $stub | Add-Member ScriptMethod ShellExecute {
        $this.Launch = $args
        throw 'Captured test launch'
    }
    $capture.Shell = $stub
    return $stub
}

try {
    $env:LOCALAPPDATA = $temp
    $null = New-Item -ItemType Directory -Path $bin,$mesh -Force
    $launcher = Join-Path $checkout 'desktop.ps1'
    Copy-Item -LiteralPath (Join-Path $source 'desktop.ps1') -Destination $launcher
    [IO.File]::WriteAllText((Join-Path $mesh 'host.key'), 'fixture')
    $stubFile = Join-Path $bin 'nightwire-supervisor.exe'
    [IO.File]::WriteAllText($stubFile, 'inert test fixture')
    $digest = (Get-FileHash -LiteralPath $stubFile).Hash.ToLowerInvariant()
    $manifest = @{state='ready';binaries=@{'nightwire-supervisor.exe'=$digest}}
    [IO.File]::WriteAllText((Join-Path $bin 'status.json'), ($manifest | ConvertTo-Json))
    foreach ($choice in 'linked','full-host','workspace','Linked','default','primary') {
        $capture = @{}
        if ($choice -eq 'primary') {
            [IO.File]::WriteAllText((Join-Path $mesh 'primary.json'), '{}')
        }
        try {
            if ($choice -in 'default','primary') { & $launcher Start -Workspace $temp }
            else { & $launcher Start -Mode $choice -Workspace $temp }
            throw 'Expected a captured launch'
        } catch {
            if ($_.Exception.GetBaseException().Message -ne 'Captured test launch') {throw}
        }
        $call = $capture.Shell.Launch
        $flag = switch ($choice) {
            'workspace' { 'workspace' }
            'default' { '--full-host' }
            'primary' { '--linked' }
            default { '--' + $choice.ToLowerInvariant() }
        }
        $expected = '--desktop "' + $checkout + '" ' + $flag + ' 127.0.0.1:8420 '
        if ($call[0] -ne (Join-Path $mesh "runtime\$digest\nightwire-supervisor.exe") -or
            $call[1] -cnotmatch ('^' + [regex]::Escape($expected) + '[a-f0-9]{32}$') -or
            $call[2] -ne $temp -or $call[3] -ne 'open' -or $call[4] -ne 0) {
            throw "Incorrect arguments for $choice"
        }
    }
    Write-Host 'PASS. Desktop launcher kept the primary host linked, defaulted to full host and respected explicit workspace mode.'
} finally {
    $env:LOCALAPPDATA = $savedProfile
    $path = [IO.Path]::GetFullPath($temp)
    if ([IO.Path]::GetDirectoryName($path) -eq [IO.Path]::GetTempPath().TrimEnd('\') -and
        [IO.Path]::GetFileName($path) -match '^nightwire-launch-[0-9a-f]{32}$') {
        Remove-Item -LiteralPath $path -Recurse -Force -ErrorAction SilentlyContinue
    }
}
