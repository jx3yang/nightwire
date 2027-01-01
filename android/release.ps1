function Get-PhoneFingerprint {
    $inputs = @(Get-ChildItem -LiteralPath "$PSScriptRoot\app\src","$PSScriptRoot\tests" -File -Recurse)
    $inputs += @(Get-ChildItem -LiteralPath $PSScriptRoot -File | Where-Object { $_.Extension -in '.ps1','.pro' })
    $manifest = @($inputs | Sort-Object FullName | ForEach-Object {
        $_.FullName.Substring($PSScriptRoot.Length) + ' ' + (Get-FileHash -LiteralPath $_.FullName -Algorithm SHA256).Hash
    }) -join "`n"
    $sha = [Security.Cryptography.SHA256]::Create()
    try { return [BitConverter]::ToString($sha.ComputeHash($utf8.GetBytes($manifest))).Replace('-', '').ToLowerInvariant() }
    finally { $sha.Dispose() }
}

# Use a stable, user-specific signing identity. Never put a signing secret in
# the repository, public feed, console, or command-line arguments.
function New-SignedPhoneRelease {
    Add-Type -AssemblyName System.Security
    $private = Join-Path $env:LOCALAPPDATA 'Nightwire\android-signing'
    $null = New-Item -ItemType Directory -Path $private -Force
    $store = "$private\nightwire.p12"
    $secret = "$private\password.dpapi"
    $job = $env:NIGHTWIRE_ANDROID_JOB
    if ($job -and ($job -cnotmatch '^[0-9a-f]{32}$' -or $Action -ne 'Publish' -or
        !(Test-Path -LiteralPath $store -PathType Leaf) -or !(Test-Path -LiteralPath $secret -PathType Leaf))) {
        throw 'A phone build requires a previously published signing identity on this PC.'
    }
    $signed = "$out\verified.apk"
    $signer = "$tools\apksigner.jar"
    $scope = [Security.Cryptography.DataProtectionScope]::CurrentUser
    $old = $env:NIGHTWIRE_APK_PASS
    try {
        if ((Test-Path -LiteralPath $secret) -ne (Test-Path -LiteralPath $store)) {
            throw 'Incomplete Android signing identity. Restore the original key and protected password before signing.'
        }
        if (!(Test-Path -LiteralPath $store)) {
            $random = [byte[]]::new(32)
            $rng = [Security.Cryptography.RandomNumberGenerator]::Create()
            try { $rng.GetBytes($random) } finally { $rng.Dispose() }
            $env:NIGHTWIRE_APK_PASS = [Convert]::ToBase64String($random)
            $protected = [Security.Cryptography.ProtectedData]::Protect($random, $null, $scope)
            Invoke-Checked "$tools\jdk\bin\keytool.exe" -genkeypair -keystore $store -storetype PKCS12 '-storepass:env' NIGHTWIRE_APK_PASS '-keypass:env' NIGHTWIRE_APK_PASS -keyalg RSA -keysize 3072 -validity 10000 -alias nightwire -dname 'CN=Nightwire Android'
            [IO.File]::WriteAllBytes($secret, $protected)
        } else {
            $bytes = [Security.Cryptography.ProtectedData]::Unprotect([IO.File]::ReadAllBytes($secret), $null, $scope)
            $env:NIGHTWIRE_APK_PASS = [Convert]::ToBase64String($bytes)
        }
        Invoke-Jvm -jar $signer sign --ks $store --ks-pass env:NIGHTWIRE_APK_PASS --key-pass env:NIGHTWIRE_APK_PASS --ks-key-alias nightwire --v4-signing-enabled false --out $signed "$out\unsigned.apk"
    } finally { $env:NIGHTWIRE_APK_PASS = $old }
    Invoke-Jvm -jar $signer verify --verbose --print-certs $signed
    $badging = (Invoke-Checked $aapt dump badging $signed) -join [Environment]::NewLine
    if (!$badging.Contains("package: name='$package' versionCode='$code' versionName='$version'") -or
        !$badging.Contains("launchable-activity: name='$package.MainActivity'")) { throw 'Unexpected package identity' }
    $apk = "$out\Nightwire.apk"
    $digest = (Get-FileHash -LiteralPath $signed -Algorithm SHA256).Hash.ToLowerInvariant()
    $size = (Get-Item -LiteralPath $signed).Length
    if ((Get-PhoneFingerprint) -ne $source) { throw 'Android sources changed during signing. Build again.' }
    $metadata = [ordered]@{ version_code=$code; version_name=$version; sha256=$digest; size=$size; notes=$Notes; source=$source }
    if ($job) { $metadata['job'] = $job }
    $json = ConvertTo-Json -InputObject $metadata -Compress
    Copy-Item -LiteralPath $signed -Destination $apk -Force
    [IO.File]::WriteAllText("$out\current.json", $json, $utf8)
    Write-Host "Verified $apk ($size bytes) SHA256 $digest"
    if ($Action -eq 'Publish') {
        $feed = Join-Path $env:LOCALAPPDATA 'Nightwire\mesh\android'
        $null = New-Item -ItemType Directory -Path $feed -Force
        $pointer = "$feed\current.json"
        if (Test-Path -LiteralPath $pointer) {
            $existing = ConvertFrom-Json ([IO.File]::ReadAllText($pointer))
            if ($existing.version_code -ge $code) { throw 'Published release is newer. Check the build clock.' }
        }
        $binary = "$feed\$digest.apk"
        if (!(Test-Path -LiteralPath $binary)) { Copy-Item -LiteralPath $signed -Destination $binary }
        if ((Get-FileHash -LiteralPath $binary -Algorithm SHA256).Hash -ne $digest) { throw 'Release copy failed verification' }
        $tmp = "$feed\current.$PID.tmp"
        [IO.File]::WriteAllText($tmp, $json, $utf8)
        if (Test-Path -LiteralPath $pointer) { [IO.File]::Replace($tmp, $pointer, "$feed\previous.json") }
        else { [IO.File]::Move($tmp, $pointer) }
        Write-Host "Published Android $version to this PC's private feed."
    }
}
