[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$Package,
    [string]$NdkDirectory = $env:NDK_HOME
)
Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
if (-not $NdkDirectory) { throw 'Set NDK_HOME or pass -NdkDirectory.' }
$hostTag = if ($IsWindows) { 'windows-x86_64' } elseif ($IsMacOS) { 'darwin-x86_64' } else { 'linux-x86_64' }
$toolchain = Join-Path $NdkDirectory "toolchains/llvm/prebuilt/$hostTag"
$readelf = Join-Path $toolchain ('bin/llvm-readelf' + $(if ($IsWindows) { '.exe' } else { '' }))
# Only public Android libraries available at minSdk 24 may satisfy system imports.
# In particular, libc++_shared.so is an app dependency, never a system library.
$systemLibraries = Join-Path $toolchain 'sysroot/usr/lib/aarch64-linux-android/24'
if (-not (Test-Path -LiteralPath $readelf) -or -not (Test-Path -LiteralPath $systemLibraries)) {
    throw 'Expected the Android NDK ARM64 tools and API 24 system stubs.'
}

function Read-Elf {
    param([string]$Path, [switch]$Bundled)
    $lines = & $readelf --file-header --program-headers --dynamic --dyn-syms --wide $Path
    if ($LASTEXITCODE -ne 0) { throw "Unable to read ELF: $Path" }
    $needed = [Collections.Generic.HashSet[string]]::new([StringComparer]::Ordinal)
    $exports = [Collections.Generic.HashSet[string]]::new([StringComparer]::Ordinal)
    $imports = [Collections.Generic.HashSet[string]]::new([StringComparer]::Ordinal)
    $arm64 = $false
    $loadCount = 0
    foreach ($line in $lines) {
        if ($line -match 'Machine:\s+AArch64') { $arm64 = $true }
        if ($Bundled -and $line -match '^\s*LOAD\s+') {
            $loadCount++
            $alignment = ($line.Trim() -split '\s+')[-1]
            if ([Convert]::ToInt64($alignment, 16) -lt 16384) { throw "ELF LOAD segment is not 16 KB aligned: $Path" }
        }
        if ($line -match '\(NEEDED\).*\[([^\]]+)\]') { [void]$needed.Add($Matches[1]) }
        if ($line -match '^\s*\d+:\s+\S+\s+\S+\s+\S+\s+(GLOBAL|WEAK)\s+(\S+)\s+(\S+)\s+(\S+)') {
            $binding, $visibility, $section, $symbol = $Matches[1], $Matches[2], $Matches[3], ($Matches[4] -split '@')[0]
            if ($section -eq 'UND') {
                if ($binding -eq 'GLOBAL') { [void]$imports.Add($symbol) }
            } elseif ($visibility -in @('DEFAULT', 'PROTECTED')) { [void]$exports.Add($symbol) }
        }
    }
    if (-not $arm64 -or ($Bundled -and $loadCount -eq 0)) { throw "Expected an ARM64 ELF shared library: $Path" }
    [pscustomobject]@{ Needed = $needed; Exports = $exports; Imports = $imports }
}

$repo = Split-Path $PSScriptRoot -Parent
$scratchRoot = [IO.Path]::GetFullPath((Join-Path $repo '.packaging'))
$scratch = Join-Path $scratchRoot ('native-' + [guid]::NewGuid().ToString('N'))
$archive = $null
try {
    New-Item -ItemType Directory -Force -Path $scratch | Out-Null
    $archive = [IO.Compression.ZipFile]::OpenRead((Resolve-Path -LiteralPath $Package).Path)
    $prefix = if ([IO.Path]::GetExtension($Package) -eq '.aab') { 'base/lib/' } else { 'lib/' }
    $bundled = [Collections.Generic.Dictionary[string,object]]::new([StringComparer]::Ordinal)
    foreach ($entry in $archive.Entries) {
        if (-not $entry.FullName.StartsWith($prefix, [StringComparison]::Ordinal) -or $entry.FullName.EndsWith('/')) { continue }
        if ($entry.FullName -notmatch ('^' + [regex]::Escape($prefix) + 'arm64-v8a/([A-Za-z0-9_.+-]+\.so)$')) {
            throw "Unexpected native package entry: $($entry.FullName)"
        }
        $name = $Matches[1]
        if ($bundled.ContainsKey($name)) { throw "Duplicate native library: $name" }
        $path = Join-Path $scratch $name
        [IO.Compression.ZipFileExtensions]::ExtractToFile($entry, $path)
        $bundled[$name] = Read-Elf $path -Bundled
    }
    $main = 'liblanvox_desktop_lib.so'
    if (-not $bundled.ContainsKey($main)) { throw "Missing $main in $Package" }
    if (-not $bundled[$main].Needed.Contains('libc++_shared.so')) {
        throw "$main must declare DT_NEEDED libc++_shared.so (Oboe C++ runtime)."
    }
    if (-not $bundled.ContainsKey('libc++_shared.so')) { throw 'Missing packaged libc++_shared.so.' }

    # Follow each packaged library's DT_NEEDED graph. Check strong imports against
    # the app and reachable dependencies; optional weak Android imports are valid.
    $libraries = [Collections.Generic.Dictionary[string,object]]::new([StringComparer]::Ordinal)
    foreach ($name in $bundled.Keys) { $libraries.Add($name, $bundled[$name]) }
    $queue = [Collections.Generic.Queue[string]]::new()
    foreach ($name in $bundled.Keys) { $queue.Enqueue($name) }
    $visited = [Collections.Generic.HashSet[string]]::new([StringComparer]::Ordinal)
    while ($queue.Count -gt 0) {
        $name = $queue.Dequeue()
        if (-not $visited.Add($name)) { continue }
        foreach ($dependency in $libraries[$name].Needed) {
            if ($dependency -notmatch '^[A-Za-z0-9_.+-]+\.so$') { throw "Invalid DT_NEEDED: $dependency" }
            if (-not $libraries.ContainsKey($dependency)) {
                $stub = Join-Path $systemLibraries $dependency
                if (-not (Test-Path -LiteralPath $stub -PathType Leaf)) {
                    throw "$name needs $dependency, absent from package and Android API 24."
                }
                $libraries[$dependency] = Read-Elf $stub
            }
            $queue.Enqueue($dependency)
        }
    }
    $available = [Collections.Generic.HashSet[string]]::new([StringComparer]::Ordinal)
    foreach ($library in $libraries.Values) { $available.UnionWith($library.Exports) }
    foreach ($name in $bundled.Keys) {
        $missing = @($bundled[$name].Imports | Where-Object { -not $available.Contains($_) } | Sort-Object)
        if ($missing.Count -gt 0) { throw "$name has unresolved strong imports: $($missing -join ', ')" }
    }
    # Kotlin external methods are resolved at runtime, so unresolved-import checks
    # cannot catch a missing/hidden JNI export. Require them on the app library.
    foreach ($method in @('nativeOperationCurrent', 'nativeSurfaceReady', 'nativeReserveImage',
            'nativeSubmitImage', 'nativeDropImage', 'nativeBeginResize', 'nativeRevoke', 'nativeOwnerClosed')) {
        $symbol = "Java_com_ygvlive_lanvox_ProjectionNativeBridge_$method"
        if (-not $bundled[$main].Exports.Contains($symbol)) {
            throw "$main is missing required Projection JNI export: $symbol"
        }
    }
    Write-Host "Native verification passed: $([IO.Path]::GetFileName($Package)) ($($bundled.Count) ARM64 libraries, C++ runtime, API 24 imports, 16 KB ELF alignment)."
} finally {
    if ($null -ne $archive) { $archive.Dispose() }
    $resolvedScratch = [IO.Path]::GetFullPath($scratch)
    if (-not $resolvedScratch.StartsWith($scratchRoot + [IO.Path]::DirectorySeparatorChar, [StringComparison]::OrdinalIgnoreCase)) {
        throw 'Unsafe native verification temporary directory.'
    }
    if (Test-Path -LiteralPath $resolvedScratch) { Remove-Item -LiteralPath $resolvedScratch -Recurse -Force }
}
