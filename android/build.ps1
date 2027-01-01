[CmdletBinding()]
param(
    [ValidateSet('Build', 'Publish', 'Test')][string]$Action = 'Build',
    [ValidateLength(0, 1000)][string]$Notes = ''
)
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
$tools = [IO.Path]::GetFullPath("$PSScriptRoot\..\..\.tools\nightwire-android")
$out = "$PSScriptRoot\build"
$src = "$PSScriptRoot\app\src"
$package = 'io.github.jx3yang.nightwire'
$utf8 = [Text.UTF8Encoding]::new($false)
$null = New-Item -ItemType Directory -Force -Path $out
Add-Type -AssemblyName System.IO.Compression.FileSystem
Add-Type -AssemblyName System.IO.Compression

function Invoke-Checked([string]$exe) {
    & $exe @args
    if ($LASTEXITCODE -ne 0) { throw "$exe failed (exit $LASTEXITCODE)" }
}
function Invoke-Jvm {
    Invoke-Checked "$tools\jdk\bin\java.exe" -Xmx640m '-XX:ActiveProcessorCount=2' @args
}
function Convert-ToJar([string]$from, [string]$destination, [string]$classpath, [string]$friend = '') {
    $kt = @(Get-ChildItem -LiteralPath $from -Recurse -File -Filter '*.kt' | Sort-Object FullName | Select-Object -ExpandProperty FullName)
    if (!$kt.Length) { throw "No Kotlin source in $from" }
    if ($friend) { $kt += "-Xfriend-paths=$friend" }
    Invoke-Jvm -cp "$tools\kotlinc\lib\*" org.jetbrains.kotlin.cli.jvm.K2JVMCompiler -no-stdlib -no-reflect -jvm-target 17 -cp $classpath -d $destination @kt
}

. "$PSScriptRoot\tools.ps1"
. "$PSScriptRoot\test.ps1"
. "$PSScriptRoot\release.ps1"
$lock = [IO.File]::Open("$out\build.lock", 'OpenOrCreate', 'ReadWrite', 'None')
try {
    Install-PhoneToolchain
    $source = Get-PhoneFingerprint
    $now = [DateTimeOffset]::UtcNow
    $version = $now.ToString('yyyy.MM.dd.HHmmss', [Globalization.CultureInfo]::InvariantCulture)
    $code = [int]($now.ToUnixTimeSeconds() - 1704067200)
    $stdlib = "$tools\kotlinc\lib\kotlin-stdlib.jar"
    $qr = "$tools\zxing-core-3.5.4.jar"
    $platform = "$tools\android.jar"
    $aapt = "$tools\aapt2.exe"
    $null = New-Item -ItemType Directory -Path "$out\generated","$out\classes","$out\dex" -Force
    Write-Host "Compiling Nightwire for Android $version"
    Invoke-Checked $aapt compile --dir "$src\main\res" -o "$out\res.zip"
    Invoke-Checked $aapt link -I $platform --manifest "$src\main\AndroidManifest.xml" --java "$out\generated" --version-code $code --version-name $version --min-sdk-version 28 --target-sdk-version 36 -o "$out\resources.apk" "$out\res.zip"
    Invoke-Checked "$tools\jdk\bin\javac.exe" --release 17 -d "$out\classes" "$out\generated\io\github\jx3yang\nightwire\R.java"
    Invoke-Checked "$tools\jdk\bin\jar.exe" cf "$out\resources.jar" -C "$out\classes" .
    Convert-ToJar "$src\main\java" "$out\app.jar" "$platform;$stdlib;$out\resources.jar;$qr"
    Test-Phone
    if ((Get-PhoneFingerprint) -ne $source) { throw 'Android sources changed during tests. Build again.' }
    if ($Action -ne 'Test') {
        Write-Host 'Shrinking, signing and verifying APK'
        Invoke-Jvm -cp "$tools\r8.jar" com.android.tools.r8.R8 --release --min-api 28 --lib $platform --pg-conf "$PSScriptRoot\rules.pro" --output "$out\dex" "$out\app.jar" "$out\resources.jar" $stdlib $qr "$tools\kotlinc\lib\annotations-13.0.jar"
        Copy-Item -LiteralPath "$out\resources.apk" -Destination "$out\unsigned.apk" -Force
        $zip = [IO.Compression.ZipFile]::Open("$out\unsigned.apk", 'Update')
        try {
            $null = [IO.Compression.ZipFileExtensions]::CreateEntryFromFile($zip, "$out\dex\classes.dex", 'classes.dex', 'Optimal')
        } finally { $zip.Dispose() }
        New-SignedPhoneRelease
    }
} finally { $lock.Dispose() }
