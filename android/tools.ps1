# Pinned command line toolchain. Keep it outside the checkout. No daemon or global SDK changes.
function Get-VerifiedTool([string]$File, [string]$Url, [string]$Digest, [switch]$Base64) {
    $dest = Join-Path $tools $File
    if (!(Test-Path -LiteralPath $dest -PathType Leaf)) {
        Write-Host "Fetching $File"
        $tmp = "$dest.$PID.download"
        try {
            & curl.exe -fLsS --retry 3 --proto '=https' --proto-redir '=https' -o $tmp $Url
            if ($LASTEXITCODE) { throw "Download failed for $File" }
            if ($Base64) {
                $bytes = [Convert]::FromBase64String([IO.File]::ReadAllText($tmp))
                [IO.File]::WriteAllBytes($tmp, $bytes)
            }
            if ((Get-FileHash -Algorithm SHA256 -LiteralPath $tmp).Hash -ne $Digest) { throw "Invalid digest for $File" }
            [IO.File]::Move($tmp, $dest)
        } finally {
            if (Test-Path -LiteralPath $tmp) { Remove-Item -LiteralPath $tmp }
        }
    } elseif ((Get-FileHash -Algorithm SHA256 -LiteralPath $dest).Hash -ne $Digest) {
        throw "Unexpected $File in $tools. Move it aside before retrying."
    }
}
function Install-PhoneToolchain {
    $null = New-Item -ItemType Directory -Force -Path $tools
    Get-VerifiedTool 'zxing-core-3.5.4.jar' 'https://repo.maven.apache.org/maven2/com/google/zxing/core/3.5.4/core-3.5.4.jar' '71DE5D89341B5FCF5DD89DA7F44E84D825D0E084CDF3EC77C9ABE26B0F0CEB13'
    Get-VerifiedTool 'temurin21.zip' 'https://github.com/adoptium/temurin21-binaries/releases/download/jdk-21.0.13.1%2B2/OpenJDK21U-jdk_x64_windows_hotspot_21.0.13.1_2.zip' 'BBEBEA1469996B276683C9299C227B294F85C847039C82633218186A4AD4FBF2'
    Get-VerifiedTool 'kotlin-compiler-2.2.21.zip' 'https://github.com/JetBrains/kotlin/releases/download/v2.2.21/kotlin-compiler-2.2.21.zip' 'A623871F1CD9C938946948B70EF9170879F0758043885BBD30C32F024E511714'
    Get-VerifiedTool 'apache-maven-3.9.11-bin.zip' 'https://repo.maven.apache.org/maven2/org/apache/maven/apache-maven/3.9.11/apache-maven-3.9.11-bin.zip' '0D7125E8C91097B36EDB990EA5934E6C68B4440EEF4EA96510A0F6815E7EEADB'
    $android = 'https://android.googlesource.com/platform/prebuilts/sdk/+/refs/heads/android16-release'
    Get-VerifiedTool 'android.jar' "$android/36/public/android.jar?format=TEXT" '738E68485655E955B2703ADFDD838F27B62A2F5FC4F95B2AD1BE82CA3D7A9F46' -Base64
    Get-VerifiedTool 'apksigner.jar' "$android/tools/linux/lib/apksigner.jar?format=TEXT" '9469C60E5E40FC5C44A2F2338509CB6600CDF065E9B50F9FA3CA6C5BE5BAE6A9' -Base64
    $google = 'https://dl.google.com/dl/android/maven2/com/android/tools'
    Get-VerifiedTool 'aapt2.jar' "$google/build/aapt2/8.13.2-14304508/aapt2-8.13.2-14304508-windows.jar" '5DC730C3DC454B76D779A46036C06FD9C874039A31E22214434ECDBE64C3300A'
    Get-VerifiedTool 'r8.jar' "$google/r8/8.13.25/r8-8.13.25.jar" '0D4F2F68C4FCBC9434EFF122F41FEB6FB1D98EFD2FAA530CEC1ABACAB1CEA03D'
    if (!(Test-Path -LiteralPath "$tools\jdk\bin\javac.exe")) {
        $null = New-Item -ItemType Directory -Force -Path "$tools\jdk"
        Invoke-Checked tar.exe -xf "$tools\temurin21.zip" -C "$tools\jdk" --strip-components=1
    }
    if (!(Test-Path -LiteralPath "$tools\kotlinc\lib\kotlin-compiler.jar")) {
        Invoke-Checked tar.exe -xf "$tools\kotlin-compiler-2.2.21.zip" -C $tools
    }
    if (!(Test-Path -LiteralPath "$tools\apache-maven-3.9.11\bin\mvn.cmd")) {
        Invoke-Checked tar.exe -xf "$tools\apache-maven-3.9.11-bin.zip" -C $tools
    }
    if (!(Test-Path -LiteralPath "$tools\aapt2.exe")) { Invoke-Checked tar.exe -xf "$tools\aapt2.jar" -C $tools aapt2.exe }
    $env:JAVA_HOME = "$tools\jdk"
    $env:Path = "$env:JAVA_HOME\bin;$env:Path"
}
