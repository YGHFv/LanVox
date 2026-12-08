[CmdletBinding()]
param(
    [string]$SigningDirectory = 'E:\MTool\Work\reamicro\signing',
    [switch]$CheckOnly
)
. (Join-Path $PSScriptRoot 'release-common.ps1')
$repo = Split-Path $PSScriptRoot -Parent
$previous = Get-Location
$scratch = Join-Path $repo ('.packaging/android-' + [guid]::NewGuid().ToString('N'))
$credentialNames = @('ANDROID_KEYSTORE_FILE', 'ANDROID_KEYSTORE_PASSWORD', 'ANDROID_KEY_ALIAS', 'ANDROID_KEY_PASSWORD', 'GRADLE_OPTS')
$saved = @{}
foreach ($name in $credentialNames) { $saved[$name] = [Environment]::GetEnvironmentVariable($name, 'Process') }
$nativeVariableNames = @('ANDROID_NDK_HOME', 'ANDROID_PLATFORM', 'ANDROID_STL')
$savedNative = @{}
foreach ($name in $nativeVariableNames) { $savedNative[$name] = [Environment]::GetEnvironmentVariable($name, 'Process') }
try {
    Set-Location -LiteralPath $repo
    $env:GRADLE_OPTS = "$env:GRADLE_OPTS -Dorg.gradle.configuration-cache=false -Dorg.gradle.daemon=false"
    Invoke-Checked node @('scripts/check-release.mjs')
    if (-not $env:ANDROID_HOME) { $env:ANDROID_HOME = $env:ANDROID_SDK_ROOT }
    if (-not $env:ANDROID_HOME -and $IsWindows) { $env:ANDROID_HOME = Join-Path $env:LOCALAPPDATA 'Android/Sdk' }
    if (-not $env:ANDROID_HOME -or -not (Test-Path -LiteralPath $env:ANDROID_HOME)) { throw 'Set ANDROID_HOME to the Android SDK.' }
    if (-not $env:NDK_HOME) { $env:NDK_HOME = Join-Path $env:ANDROID_HOME 'ndk/28.2.13676358' }
    if (-not (Test-Path -LiteralPath $env:NDK_HOME)) { throw 'Install Android NDK 28.2.13676358.' }
    # The bundled Opus build consumes these names; keep the same NDK/API as CPAL.
    $env:ANDROID_NDK_HOME = $env:NDK_HOME
    $env:ANDROID_PLATFORM = 'android-24'
    $env:ANDROID_STL = 'c++_shared'
    if (-not (Get-Command cmake -ErrorAction SilentlyContinue)) { throw 'Install CMake 3.16 or newer and add it to PATH for bundled Opus.' }
    if (-not $env:JAVA_HOME -or -not (Test-Path -LiteralPath $env:JAVA_HOME)) { throw 'Set JAVA_HOME to JDK 21 or newer.' }
    $keytool = Join-Path $env:JAVA_HOME ('bin/keytool' + $(if ($IsWindows) { '.exe' } else { '' }))
    $jarsigner = Join-Path $env:JAVA_HOME ('bin/jarsigner' + $(if ($IsWindows) { '.exe' } else { '' }))
    New-Item -ItemType Directory -Force -Path $scratch | Out-Null
    if ($env:ANDROID_KEYSTORE_BASE64) {
        $env:ANDROID_KEYSTORE_FILE = Join-Path $scratch 'release.jks'
        [IO.File]::WriteAllBytes($env:ANDROID_KEYSTORE_FILE, [Convert]::FromBase64String($env:ANDROID_KEYSTORE_BASE64))
    } elseif (-not $env:ANDROID_KEYSTORE_FILE) {
        $secrets = @{}
        $secretFile = Join-Path $SigningDirectory 'reamicro-release-secrets.txt'
        foreach ($line in [IO.File]::ReadAllLines($secretFile)) {
            if ($line -match '^\s*([A-Z_]+)\s*=(.*)$') { $secrets[$Matches[1]] = $Matches[2].Trim() }
        }
        foreach ($suffix in @('KEY_ALIAS', 'STORE_PASSWORD', 'KEY_PASSWORD')) {
            if (-not $secrets["REAMICRO_RELEASE_$suffix"]) { throw "Signing input missing: REAMICRO_RELEASE_$suffix" }
        }
        $env:ANDROID_KEYSTORE_FILE = Join-Path $SigningDirectory 'reamicro-release.jks'
        $env:ANDROID_KEY_ALIAS = $secrets['REAMICRO_RELEASE_KEY_ALIAS']
        $env:ANDROID_KEYSTORE_PASSWORD = $secrets['REAMICRO_RELEASE_STORE_PASSWORD']
        $env:ANDROID_KEY_PASSWORD = $secrets['REAMICRO_RELEASE_KEY_PASSWORD']
        $secrets.Clear()
    }
    foreach ($name in $credentialNames | Where-Object { $_ -ne 'GRADLE_OPTS' }) {
        if (-not [Environment]::GetEnvironmentVariable($name, 'Process')) { throw "Missing signing environment variable: $name" }
    }
    $env:ANDROID_KEYSTORE_FILE = (Resolve-Path -LiteralPath $env:ANDROID_KEYSTORE_FILE).Path
    # Validate the alias and keystore without placing passwords in process arguments or logs.
    & $keytool -list -keystore $env:ANDROID_KEYSTORE_FILE -alias $env:ANDROID_KEY_ALIAS '-storepass:env' ANDROID_KEYSTORE_PASSWORD *> $null
    if ($LASTEXITCODE -ne 0) { throw 'Unable to open the signing keystore/alias; check signing input.' }
    if ($CheckOnly) { Write-Host 'Android SDK, NDK, signing keystore and version preflight passed.'; return }
    & (Join-Path $PSScriptRoot 'test-android-native.ps1') -NdkDirectory $env:NDK_HOME
    $output = Join-Path $repo 'dist/releases/android'
    Assert-EmptyReleaseDirectory $output
    if (-not (Test-Path 'apps/desktop/src-tauri/gen/android/app/build.gradle.kts')) {
        Invoke-Checked pnpm @('--dir', 'apps/desktop', 'tauri', 'android', 'init', '--ci', '--skip-targets-install')
    }
    Invoke-Checked node @('scripts/prepare-android.mjs')
    $lockPaths = @('Cargo.lock', 'apps/desktop/src-tauri/Cargo.lock')
    $lockHashes = @{}
    foreach ($path in $lockPaths) { $lockHashes[$path] = (Get-FileHash -LiteralPath $path).Hash }
    # Tauri Android has no --locked CLI switch; detect any dependency resolution drift.
    Invoke-Checked pnpm @('--dir', 'apps/desktop', 'tauri', 'android', 'build', '--ci', '--target', 'aarch64', '--apk', '--aab')
    foreach ($path in $lockPaths) {
        if ((Get-FileHash -LiteralPath $path).Hash -ne $lockHashes[$path]) { throw "Build changed $path; update and verify lockfiles before release." }
    }
    $outputs = 'apps/desktop/src-tauri/gen/android/app/build/outputs'
    # Gradle can correctly reuse up-to-date outputs; validate their identity below.
    $apks = @(Get-ChildItem -Path "$outputs/apk/universal/release" -File -Filter '*.apk' | Where-Object { $_.Name -notmatch 'unsigned|debug' })
    $aabs = @(Get-ChildItem -Path "$outputs/bundle/universalRelease" -File -Filter '*.aab')
    if ($apks.Count -eq 0 -or $aabs.Count -eq 0) { throw 'Expected signed ARM64 APK and AAB outputs.' }
    $tools = Join-Path $env:ANDROID_HOME 'build-tools/36.0.0'
    $apksigner = Join-Path $tools ('apksigner' + $(if ($IsWindows) { '.bat' } else { '' }))
    $aapt = Join-Path $tools ('aapt' + $(if ($IsWindows) { '.exe' } else { '' }))
    $zipalign = Join-Path $tools ('zipalign' + $(if ($IsWindows) { '.exe' } else { '' }))
    $certFile = Join-Path $scratch 'certificate.der'
    & $keytool -exportcert -keystore $env:ANDROID_KEYSTORE_FILE -alias $env:ANDROID_KEY_ALIAS '-storepass:env' ANDROID_KEYSTORE_PASSWORD -file $certFile *> $null
    if ($LASTEXITCODE -ne 0) { throw 'Unable to export signing certificate for verification.' }
    $expectedCert = (Get-FileHash -LiteralPath $certFile -Algorithm SHA256).Hash.ToLowerInvariant()
    foreach ($apk in $apks) {
        $verification = & $apksigner verify --verbose --print-certs $apk.FullName 2>&1
        if ($LASTEXITCODE -ne 0 -or -not (($verification -join "`n").ToLowerInvariant().Contains($expectedCert))) { throw 'APK signature does not match the configured release key.' }
        $badging = & $aapt dump badging $apk.FullName 2>&1
        $badgingText = $badging -join "`n"
        $version = (Get-Content 'apps/desktop/src-tauri/tauri.conf.json' -Raw | ConvertFrom-Json).version
        if ($LASTEXITCODE -ne 0 -or -not ($badgingText -match "package: name='com.ygvlive.lanvox'")) { throw 'APK package validation failed.' }
        if (-not $badgingText.Contains("versionName='$version'") -or -not ($badgingText -match "native-code: 'arm64-v8a'\s*(?:\r?\n|$)")) { throw 'APK release version or ABI validation failed.' }
        Invoke-Checked $zipalign @('-c', '-P', '16', '4', $apk.FullName)
        & (Join-Path $PSScriptRoot 'verify-android-native.ps1') -Package $apk.FullName -NdkDirectory $env:NDK_HOME
        Copy-Item -LiteralPath $apk.FullName -Destination (Join-Path $output "LanVox-arm64-$($apk.Name)")
    }
    foreach ($aab in $aabs) {
        $verification = & $jarsigner '-J-Duser.language=en' '-J-Duser.country=US' -verify -verbose -certs $aab.FullName 2>&1
        if ($LASTEXITCODE -ne 0 -or -not (($verification -join "`n") -match 'jar verified')) { throw 'AAB signature validation failed.' }
        $bundleCert = & $keytool -printcert -jarfile $aab.FullName 2>&1
        if ($LASTEXITCODE -ne 0 -or -not (($bundleCert -join '').Replace(':', '').ToLowerInvariant().Contains($expectedCert))) { throw 'AAB signer does not match the configured release key.' }
        & (Join-Path $PSScriptRoot 'verify-android-native.ps1') -Package $aab.FullName -NdkDirectory $env:NDK_HOME
        Copy-Item -LiteralPath $aab.FullName -Destination (Join-Path $output "LanVox-arm64-$($aab.Name)")
    }
    Write-ReleaseChecksums $output 'android'
    Write-Host "Verified Android packages: $output"
} finally {
    foreach ($name in $credentialNames) { [Environment]::SetEnvironmentVariable($name, $saved[$name], 'Process') }
    foreach ($name in $nativeVariableNames) { [Environment]::SetEnvironmentVariable($name, $savedNative[$name], 'Process') }
    $scratchFull = [IO.Path]::GetFullPath($scratch)
    $packagingRoot = [IO.Path]::GetFullPath((Join-Path $repo '.packaging')) + [IO.Path]::DirectorySeparatorChar
    if (-not $scratchFull.StartsWith($packagingRoot, [StringComparison]::OrdinalIgnoreCase)) { throw 'Unsafe temporary directory.' }
    if (Test-Path -LiteralPath $scratchFull) { Remove-Item -LiteralPath $scratchFull -Recurse -Force }
    Set-Location -LiteralPath $previous.Path
}
