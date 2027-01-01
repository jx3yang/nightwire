# Local owner action, also used by a supervised Discord maintenance job.
param([ValidateSet('All','API','Discord','Scheduler','Runners','Restart','Rollback','GitHub')][string]$Part='All')
$ErrorActionPreference='Stop'
$root=Split-Path -Parent $PSScriptRoot
$ready=Join-Path $root 'native\target\nightwire-ready'
$runtime=Join-Path $env:LOCALAPPDATA 'Nightwire\mesh\runtime'
$primary=Test-Path -LiteralPath (Join-Path $runtime '..\primary.json')
$script=Join-Path $root 'desktop.ps1'
function Test-NightwireRelease([string]$Verifier){
    if (!(Test-Path -LiteralPath $Verifier)){return $false}
    # The verifier is a GUI subsystem binary. PowerShell can return before it exits.
    $verification=Start-Process -FilePath $Verifier -ArgumentList @('--check-ready', ('"'+$root+'"')) -WindowStyle Hidden -Wait -PassThru
    return ($verification.ExitCode -eq 0)
}
function Get-ComponentStatus([string]$Name) {
    foreach ($dir in Get-ChildItem -LiteralPath (Join-Path $runtime 'runners') -Directory) {
        $kind=Join-Path $dir.FullName 'component'
        $online=Join-Path $dir.FullName 'online'
        if ((Test-Path -LiteralPath $online) -and (Test-Path -LiteralPath $kind) -and
            !(Test-Path -LiteralPath (Join-Path $dir.FullName 'exited')) -and
            !(Test-Path -LiteralPath (Join-Path $dir.FullName 'kill'))) {
            try { if ([IO.File]::ReadAllText($kind) -eq $Name) {return [IO.File]::ReadAllText($online)} } catch [IO.IOException] {continue}
        }
    }
}
function Write-Version([string]$File,[string]$Hash){
    $tmp=$File+'.'+[Guid]::NewGuid().ToString('N')
    [IO.File]::WriteAllText($tmp,$Hash)
    if (Test-Path -LiteralPath $File){[IO.File]::Replace($tmp,$File,$File+'.previous')}
    else {[IO.File]::Move($tmp,$File)}
}
function Set-ComponentVersion([string]$Name){
    $file=Join-Path $runtime "$Name.version"
    $prior=if(Test-Path -LiteralPath $file){[IO.File]::ReadAllText($file)}
    if ($digest -ne $apiDigest){
        $dest=Join-Path $runtime "components\$digest"
        $null=New-Item -ItemType Directory -Force -Path $dest
        $copy=Join-Path $dest 'nightwire.exe'
        if (!(Test-Path -LiteralPath $copy)){[IO.File]::Copy($exe,$copy)}
        if ((Get-FileHash -LiteralPath $copy).Hash -ne $digest){throw 'Component hash mismatch'}
        Write-Version $file $digest
    } elseif ($prior) {Remove-Item -LiteralPath $file}
    if ($Name -eq 'runners' -or (Get-ComponentStatus $Name) -eq $digest){return}
    $refresh=Join-Path $runtime "$Name.refresh"
    $null=New-Item -ItemType File -Force -Path $refresh
    $until=[DateTime]::UtcNow.AddSeconds(65)
    do{
        Start-Sleep -Milliseconds 500
        if ((Get-ComponentStatus $Name) -eq $digest){Write-Output "$Name online";return}
    }while([DateTime]::UtcNow -lt $until)
    if ($prior) {Write-Version $file $prior}
    elseif(Test-Path -LiteralPath $file){Remove-Item -LiteralPath $file}
    $null=New-Item -ItemType File -Force -Path $refresh
    throw "$Name did not acknowledge the update. Previous selection restored."
}
function Get-DesktopBinary {
    $state=Get-Content -Raw -LiteralPath (Join-Path $runtime 'state.json') | ConvertFrom-Json
    if ($state.current -notmatch '^desktop-[a-zA-Z0-9_-]+$|^remote-[a-zA-Z0-9_-]+$'){throw 'Invalid desktop state.'}
    $binary=Join-Path $runtime "releases\$($state.current)\nightwire.exe"
    $process=Get-CimInstance Win32_Process -Filter "ParentProcessId=$([int]$state.supervisor)" |
        Where-Object { $_.ExecutablePath -eq $binary -and $_.CommandLine -match ' mesh serve' }
    if (!$process){throw 'Desktop backend unavailable.'}
    return $binary
}
$lock=[IO.File]::Open((Join-Path $runtime 'update.lock'),'OpenOrCreate','ReadWrite','None')
try {
    $api=Get-DesktopBinary
    if ($Part -in 'Restart','Rollback','GitHub'){
        & $script $Part
        if ($Part -eq 'Restart' -or !$primary){return}
        $exe=Get-DesktopBinary
        $digest=(Get-FileHash -LiteralPath $exe).Hash.ToLowerInvariant()
    } else {
        $check=Join-Path $ready 'nightwire-supervisor.exe'
        if (!(Test-NightwireRelease $check)){
            & (Join-Path $root 'build.cmd')
            if ($LASTEXITCODE){throw 'Build failed. Nothing was activated.'}
            if (!(Test-NightwireRelease $check)){throw 'Source changed during build.'}
        }
        $exe=Join-Path $ready 'nightwire.exe'
        $digest=(Get-FileHash -LiteralPath $exe).Hash.ToLowerInvariant()
        if ($Part -in 'All','API' -and (Get-FileHash -LiteralPath $api).Hash -ne $digest){
            & $script Update
            if ((Get-FileHash -LiteralPath (Get-DesktopBinary)).Hash -ne $digest){throw 'Unexpected backend version.'}
        }
    }
    $apiDigest=(Get-FileHash -LiteralPath (Get-DesktopBinary)).Hash.ToLowerInvariant()
    if ($Part -eq 'API'){return}
    if ($Part -in 'All','Rollback','GitHub'){
        Set-ComponentVersion 'runners'
        if ($primary){Set-ComponentVersion 'scheduler';Set-ComponentVersion 'discord'}
    } elseif($Part -eq 'Runners' -or $primary){Set-ComponentVersion $Part.ToLowerInvariant()}
    else {throw 'Discord is managed separately on this machine.'}
} finally {$lock.Dispose()}
