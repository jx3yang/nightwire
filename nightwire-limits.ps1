# Claude status line filter. Never persist raw input or write it to diagnostics.
param([switch]$Forward)
$ErrorActionPreference = 'Stop'
$utf8 = New-Object System.Text.UTF8Encoding $false
$reader = New-Object IO.StreamReader([Console]::OpenStandardInput(), $utf8)
$raw = $reader.ReadToEnd()
$label = 'Claude Code'
try {
    $data = $raw | ConvertFrom-Json -ErrorAction Stop
    $now = [DateTimeOffset]::UtcNow.ToUnixTimeSeconds()
    $limits = @{}
    foreach ($key in 'five_hour','seven_day') {
        $w = $data.rate_limits.$key
        if ($w.used_percentage -isnot [ValueType] -or $w.used_percentage -is [bool] -or
            ($w.resets_at -isnot [long] -and $w.resets_at -isnot [int])) { continue }
        $used = [double]$w.used_percentage
        $reset = [long]$w.resets_at
        $seconds = if ($key -eq 'five_hour') { 18000 } else { 604800 }
        if ($used -ge 0 -and $used -le 100 -and $reset -gt $now -and $reset -le ($now+$seconds+300)) {
            $limits[$key] = @{ used_percentage=$used; resets_at=$reset }
            $name = if ($key -eq 'five_hour') { '5h' } else { '7d' }
            $label += " | $name $(100-$used)% left"
        }
    }
    if ($limits.Count) {
        $dir = Join-Path $env:LOCALAPPDATA 'RealityMarble'
        [void][IO.Directory]::CreateDirectory($dir)
        $file = Join-Path $dir 'claude-limits.json'
        $tmp = Join-Path $dir ([IO.Path]::GetRandomFileName())
        try {
            $json = @{rate_limits=$limits} | ConvertTo-Json -Depth 4 -Compress
            [IO.File]::WriteAllText($tmp,$json,$utf8)
            if ([IO.File]::Exists($file)) { [IO.File]::Replace($tmp,$file,[NullString]::Value) }
            else { [IO.File]::Move($tmp,$file) }
        } finally { if ([IO.File]::Exists($tmp)) { [IO.File]::Delete($tmp) } }
    }
} catch { } # Quota export must never break the original status line.
[Console]::OutputEncoding = $utf8
if ($Forward) { [Console]::Write($raw) } else { [Console]::WriteLine($label) }
