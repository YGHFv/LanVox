[CmdletBinding()]
param([Parameter(Mandatory)][string]$NdkDirectory)
Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
$repo = Split-Path $PSScriptRoot -Parent
$scratchRoot = [IO.Path]::GetFullPath((Join-Path $repo '.packaging'))
$scratch = Join-Path $scratchRoot ('native-tests-' + [guid]::NewGuid().ToString('N'))
$hostTag = if ($IsWindows) { 'windows-x86_64' } elseif ($IsMacOS) { 'darwin-x86_64' } else { 'linux-x86_64' }
$toolchain = Join-Path $NdkDirectory "toolchains/llvm/prebuilt/$hostTag"
$clang = Join-Path $toolchain ('bin/clang' + $(if ($IsWindows) { '.exe' } else { '' }))
$runtimeDirectory = Join-Path $toolchain 'sysroot/usr/lib/aarch64-linux-android'
$verifier = Join-Path $PSScriptRoot 'verify-android-native.ps1'

function New-Fixture {
    param([string]$Name, [string]$Source, [switch]$Shared, [switch]$BundleRuntime, [switch]$Aab, [int]$Alignment = 16384)
    $tree = Join-Path $scratch $Name
    $libDirectory = Join-Path $tree $(if ($Aab) { 'base/lib/arm64-v8a' } else { 'lib/arm64-v8a' })
    New-Item -ItemType Directory -Force -Path $libDirectory | Out-Null
    $sourceFile = Join-Path $scratch "$Name.c"
    [IO.File]::WriteAllText($sourceFile, $Source)
    $arguments = @('--target=aarch64-linux-android24', '-shared', '-nostdlib', "-Wl,-z,max-page-size=$Alignment", $sourceFile, '-o', (Join-Path $libDirectory 'liblanvox_desktop_lib.so'))
    if ($Shared) { $arguments += @('-Wl,--no-as-needed', "-L$runtimeDirectory", '-lc++_shared') }
    & $clang @arguments
    if ($LASTEXITCODE -ne 0) { throw "Unable to compile native fixture: $Name" }
    if ($BundleRuntime) { Copy-Item -LiteralPath (Join-Path $runtimeDirectory 'libc++_shared.so') -Destination $libDirectory }
    $package = Join-Path $scratch ($Name + $(if ($Aab) { '.aab' } else { '.apk' }))
    [IO.Compression.ZipFile]::CreateFromDirectory($tree, $package)
    return $package
}

function Assert-Rejected {
    param([string]$Package, [string]$Expected)
    try { & $verifier -Package $Package -NdkDirectory $NdkDirectory }
    catch {
        if ($_.Exception.Message.Contains($Expected)) {
            Write-Host "Native regression passed: $([IO.Path]::GetFileName($Package)) rejected ($Expected)."
            return
        }
        throw
    }
    throw "Verifier accepted invalid native fixture: $Package"
}

try {
    New-Item -ItemType Directory -Force -Path $scratch | Out-Null
    $source = 'extern void __cxa_pure_virtual(void); void fixture(void) { __cxa_pure_virtual(); }'
    $projectionMethods = @('nativeOperationCurrent', 'nativeSurfaceReady', 'nativeReserveImage',
        'nativeSubmitImage', 'nativeDropImage', 'nativeBeginResize', 'nativeRevoke', 'nativeOwnerClosed')
    $projectionExports = ($projectionMethods | ForEach-Object {
        "void Java_com_ygvlive_lanvox_ProjectionNativeBridge_$_(void) {}"
    }) -join "`n"
    $legacy = New-Fixture -Name 'missing-needed' -Source $source
    Assert-Rejected $legacy 'must declare DT_NEEDED libc++_shared.so'
    $missingRuntime = New-Fixture -Name 'missing-runtime' -Source $source -Shared
    Assert-Rejected $missingRuntime 'Missing packaged libc++_shared.so'
    $missingSymbol = New-Fixture -Name 'missing-symbol' -Source 'extern void lanvox_missing_symbol(void); void fixture(void) { lanvox_missing_symbol(); }' -Shared -BundleRuntime
    Assert-Rejected $missingSymbol 'unresolved strong imports: lanvox_missing_symbol'
    $unaligned = New-Fixture -Name 'unaligned' -Source $source -Shared -BundleRuntime -Alignment 4096
    Assert-Rejected $unaligned 'ELF LOAD segment is not 16 KB aligned'
    foreach ($aab in @($false, $true)) {
        $good = New-Fixture -Name "valid-$aab" -Source ($source + "`n" + $projectionExports) -Shared -BundleRuntime -Aab:$aab
        & $verifier -Package $good -NdkDirectory $NdkDirectory
    }
    foreach ($method in $projectionMethods) {
        $symbol = "Java_com_ygvlive_lanvox_ProjectionNativeBridge_$method"
        $remaining = $projectionExports.Replace("void $symbol(void) {}", '')
        $missingJni = New-Fixture -Name "missing-$method" -Source ($source + "`n" + $remaining) -Shared -BundleRuntime
        Assert-Rejected $missingJni "missing required Projection JNI export: $symbol"
    }
    $hidden = $projectionExports.Replace('void Java_com_ygvlive_lanvox_ProjectionNativeBridge_nativeSubmitImage',
        '__attribute__((visibility("hidden"))) void Java_com_ygvlive_lanvox_ProjectionNativeBridge_nativeSubmitImage')
    $hiddenJni = New-Fixture -Name 'hidden-projection-export' -Source ($source + "`n" + $hidden) -Shared -BundleRuntime
    Assert-Rejected $hiddenJni 'missing required Projection JNI export: Java_com_ygvlive_lanvox_ProjectionNativeBridge_nativeSubmitImage'
    Write-Host 'All fifteen Android native verification regression cases passed.'
} finally {
    $resolvedScratch = [IO.Path]::GetFullPath($scratch)
    if (-not $resolvedScratch.StartsWith($scratchRoot + [IO.Path]::DirectorySeparatorChar, [StringComparison]::OrdinalIgnoreCase)) {
        throw 'Unsafe native regression temporary directory.'
    }
    if (Test-Path -LiteralPath $resolvedScratch) { Remove-Item -LiteralPath $resolvedScratch -Recurse -Force }
}
