# Run once on Windows installations without a Reality Marble exporter.
[CmdletBinding()]
param()
$ErrorActionPreference = 'Stop'
$dir = Join-Path $env:USERPROFILE '.claude'
$settings = Join-Path $dir 'settings.json'
$target = Join-Path $dir 'nightwire-limits.ps1'
$utf8 = New-Object System.Text.UTF8Encoding $false
$config = if (Test-Path -LiteralPath $settings) {
    [IO.File]::ReadAllText($settings) | ConvertFrom-Json
} else { [pscustomobject]@{} }
if ($config -isnot [pscustomobject]) { throw 'Expected a Claude settings object.' }
$old = $config.statusLine.command
if ($old -match 'nightwire-limits\.ps1|reality[-_]?marble') {
    Write-Output 'Existing usage exporter detected. No changes.'
    return
}
$existing = Join-Path $dir 'statusline.ps1'
if ($old -match 'statusline\.ps1' -and (Test-Path -LiteralPath $existing) -and
    [IO.File]::ReadAllText($existing).Contains('claude-limits.json')) {
    Write-Output 'Shared status line already configured. No changes.'
    return
}
if ($null -ne $config.statusLine -and ($config.statusLine.type -ne 'command' -or $old -isnot [string] -or !$old.Trim())) {
    throw 'Cannot safely wrap this status line. Settings unchanged.'
}
$path = $target.Replace('\','/')
if ($path -match '[$' + [char]96 + '"]') { throw 'Unsupported shell characters in profile path.' }
$command = 'powershell.exe -NoProfile -NonInteractive -ExecutionPolicy Bypass -File "' + $path + '"'
if ($old) {
    # Keep the existing command in Claude's own shell. Forward original UTF-8 input via stdin.
    $config.statusLine.command = $command + ' -Forward | ' + $old
} else {
    $config | Add-Member -Force -NotePropertyName statusLine -NotePropertyValue ([pscustomobject]@{type='command';command=$command})
}
$json = $config | ConvertTo-Json -Depth 100 -WarningAction Stop
[void][IO.Directory]::CreateDirectory($dir)
$source = Join-Path $PSScriptRoot 'nightwire-limits.ps1'
if (Test-Path -LiteralPath $target) {
    if ((Get-FileHash -LiteralPath $target).Hash -ne (Get-FileHash -LiteralPath $source).Hash) {
        throw 'Exporter filename already in use. Settings unchanged.'
    }
} else { [IO.File]::Copy($source,$target) }
$tmp = Join-Path $dir ([IO.Path]::GetRandomFileName())
try {
    [IO.File]::WriteAllText($tmp,$json,$utf8)
    if (Test-Path -LiteralPath $settings) { [IO.File]::Replace($tmp,$settings,[NullString]::Value) }
    else { [IO.File]::Move($tmp,$settings) }
} finally { if ([IO.File]::Exists($tmp)) { [IO.File]::Delete($tmp) } }
Write-Output 'Claude usage export configured. Start a new interactive Claude Code session.'
