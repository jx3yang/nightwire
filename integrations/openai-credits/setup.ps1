[CmdletBinding()]
param(
    [ValidateSet('Edge','Chrome')]
    [string]$Browser = 'Edge',
    [switch]$Remove
)
$ErrorActionPreference = 'Stop'
$name = 'io.github.jx3yang.nightwire.credits'
$vendor = if ($Browser -eq 'Edge') {'Microsoft\Edge'} else {'Google\Chrome'}
$registry = "HKCU:\Software\$vendor\NativeMessagingHosts\$name"
$folder = Join-Path $env:LOCALAPPDATA 'Nightwire'
$file = Join-Path $folder 'openai-credits-host.json'
if ($Remove) {
    if (Test-Path -LiteralPath $registry) {
        if ((Get-Item -LiteralPath $registry).GetValue('') -ne $file) {
            throw 'Another host registration is present. Nothing removed.'
        }
        Remove-Item -LiteralPath $registry
    }
    Write-Output "Unregistered for $Browser. Remove the extension in your browser."
    return
}
$ready = Join-Path $PSScriptRoot '..\..\native\target\nightwire-ready'
$exe = (Get-Item -LiteralPath (Join-Path $ready 'nightwire.exe')).FullName
$report = Get-Content -LiteralPath (Join-Path $ready 'status.json') -Raw | ConvertFrom-Json
if ($report.state -ne 'ready' -or (Get-FileHash -LiteralPath $exe).Hash -ne $report.binaries.'nightwire.exe') {
    throw 'Run build.cmd and wait for READY before registering.'
}
if ((Test-Path -LiteralPath $registry) -and (Get-Item -LiteralPath $registry).GetValue('') -ne $file) {
    throw 'Another host registration is present. Nothing changed.'
}
if (Test-Path -LiteralPath $file) {
    $prior = Get-Content -LiteralPath $file -Raw | ConvertFrom-Json
    if ($prior.name -ne $name -or $prior.allowed_origins.Count -ne 1 -or
            $prior.allowed_origins[0] -ne 'chrome-extension://jbjmpmglpmkoigaipijeghngnhnehigd/') {
        throw 'Unrecognized native messaging manifest. Nothing changed.'
    }
}
$hostJson = [ordered]@{
    name=$name
    description='Nightwire OpenAI API credit balance'
    path=$exe
    type='stdio'
    allowed_origins=@('chrome-extension://jbjmpmglpmkoigaipijeghngnhnehigd/')
} | ConvertTo-Json
[void][IO.Directory]::CreateDirectory($folder)
[IO.File]::WriteAllText($file, $hostJson, [Text.UTF8Encoding]::new($false))
if (!(Test-Path -LiteralPath $registry)) { [void](New-Item -Path $registry -Force) }
Set-Item -LiteralPath $registry -Value $file
Write-Output "Registered for $Browser. Use Load unpacked in the extensions page and choose:"
Write-Output (Join-Path $PSScriptRoot 'extension')
