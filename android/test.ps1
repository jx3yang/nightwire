function Test-Phone {
    $pom = "$PSScriptRoot\tests\pom.xml"
    $mp = 'org.apache.maven.plugins:maven-dependency-plugin:3.8.1'
    $maven = "$tools\apache-maven-3.9.11\bin\mvn.cmd"
    $cp = "$out\classpath.txt"
    if (!(Test-Path -LiteralPath $cp) -or (Get-Item -LiteralPath $cp).LastWriteTimeUtc -lt (Get-Item -LiteralPath $pom).LastWriteTimeUtc) {
        Invoke-Checked $maven -q -B -f $pom "-Dmaven.repo.local=$tools\m2" "${mp}:build-classpath" "-Dmdep.outputFile=$cp"
    }
    $null = New-Item -ItemType Directory -Path "$out\testlibs" -Force
    $libraries = foreach ($f in ([IO.File]::ReadAllText($cp).Trim() -split ';')) {
        if ($f.EndsWith('.aar')) {
            $target = Join-Path "$out\testlibs" ([IO.Path]::GetFileNameWithoutExtension($f) + '.jar')
            $z = [IO.Compression.ZipFile]::OpenRead($f)
            try {
                if (!(Test-Path -LiteralPath $target) -or (Get-Item -LiteralPath $target).Length -ne $z.GetEntry('classes.jar').Length) {
                    [IO.Compression.ZipFileExtensions]::ExtractToFile($z.GetEntry('classes.jar'), $target, $true)
                }
            } finally { $z.Dispose() }
            $target
        } else { $f }
    }
    $sdks = "$tools\m2\org\robolectric\android-all-instrumented"
    $runner = "$out\testenv"
    $null = New-Item -ItemType Directory -Force -Path "$runner\com\android\tools"
    foreach ($v in '9-robolectric-4913185-2-i7','15-robolectric-13954326-i7','16-robolectric-13921718-i7') {
        $jar = "android-all-instrumented-$v.jar"
        if (!(Test-Path -LiteralPath "$sdks\$v\$jar")) {
            Invoke-Checked $maven -q -B -f $pom "-Dmaven.repo.local=$tools\m2" "${mp}:get" "-Dartifact=org.robolectric:android-all-instrumented:$v" -Dtransitive=false
        }
        if (!(Test-Path -LiteralPath "$runner\$jar")) {
            try { $null = New-Item -ItemType HardLink -Target "$sdks\$v\$jar" -Path "$runner\$jar" }
            catch { Copy-Item -LiteralPath "$sdks\$v\$jar" -Destination "$runner\$jar" }
        }
    }
    $config = @(
        "android_resource_apk=$out/resources.apk"
        "android_merged_manifest=$src/main/AndroidManifest.xml"
        "android_custom_package=$package"
        "android_merged_resources=$src/main/res"
    ) -join [Environment]::NewLine
    [IO.File]::WriteAllText("$runner\com\android\tools\test_config.properties", $config.Replace('\','/'), $utf8)
    $classpath = "$out\app.jar;$out\resources.jar;$stdlib;$qr;$($libraries -join ';');$platform"
    Convert-ToJar "$src\test\java" "$out\tests.jar" $classpath "$out\app.jar"
    $classes = @(Get-ChildItem -LiteralPath "$src\test\java" -Recurse -File -Filter '*Test.kt' | Sort-Object Name | ForEach-Object { "$package.$($_.BaseName)" })
    if (!$classes.Length) { throw 'No Android tests found' }
    Invoke-Jvm "-Drobolectric.dependency.dir=$runner" "-Dnightwire.output=$out" "-Djava.awt.headless=true" -cp "$runner;$out\tests.jar;$classpath" org.junit.runner.JUnitCore @classes
}
