[CmdletBinding()]
param([switch] $CheckOnly)

$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'workspace-cache-path.ps1')
$repoRoot = (Resolve-Path -LiteralPath (Split-Path $PSScriptRoot -Parent)).Path.TrimEnd('\', '/')
if (-not (Test-Path -LiteralPath (Join-Path $repoRoot 'crates/lanvox-core/Cargo.toml'))) {
    throw 'Expected the LanVox workspace; refusing to clean another project.'
}
$workspaceAncestor = Get-Item -LiteralPath $repoRoot -Force
while ($workspaceAncestor) {
    if ($workspaceAncestor.Attributes -band [IO.FileAttributes]::ReparsePoint) {
        throw "Workspace path traverses a reparse point: $($workspaceAncestor.FullName)"
    }
    $workspaceAncestor = $workspaceAncestor.Parent
}

function Resolve-WorkspaceCache([string] $relative) {
    Resolve-LanVoxWorkspaceCachePath $repoRoot $relative
}
# Resolve the complete plan before the first mutation. In particular, a bad
# Gradle wrapper must not be discovered only after Cargo output was removed.
$cachePaths = @('target', 'apps/desktop/src-tauri/target', '.packaging/build-target', '.packaging/probes/opus-native/target')
$resolvedCaches = @{}
foreach ($relative in $cachePaths) { $resolvedCaches[$relative] = Resolve-WorkspaceCache $relative }
$goCache = Resolve-WorkspaceCache '.packaging/go-cache'
$androidOutput = Resolve-WorkspaceCache 'apps/desktop/src-tauri/gen/android/app/build'
if ($androidOutput) {
    $androidProject = Resolve-WorkspaceCache 'apps/desktop/src-tauri/gen/android'
    $androidWrapperName = if ($IsWindows) { 'gradlew.bat' } else { 'gradlew' }
    $androidWrapper = Resolve-WorkspaceCache "apps/desktop/src-tauri/gen/android/$androidWrapperName"
    if (-not $androidWrapper -or -not (Test-Path -LiteralPath $androidWrapper -PathType Leaf)) {
        throw 'Android output exists but the workspace Gradle wrapper is missing.'
    }
}
$generatedPaths = @('dist/releases', 'apps/desktop/dist', 'apps/desktop/test-results', 'apps/desktop/playwright-report')
foreach ($relative in $generatedPaths) {
    $resolvedCaches[$relative] = Resolve-WorkspaceCache $relative
    if ($resolvedCaches[$relative]) {
        $linkedChildren = @(Get-ChildItem -LiteralPath $resolvedCaches[$relative] -Recurse -Force -Attributes ReparsePoint)
        if ($linkedChildren.Count -ne 0) { throw "Generated output contains a reparse point: $relative" }
    }
}
if ($CheckOnly) {
    foreach ($relative in @($cachePaths) + @('.packaging/go-cache', 'apps/desktop/src-tauri/gen/android/app/build') + @($generatedPaths)) {
        [pscustomobject]@{ Path = $relative; Exists = [bool](Resolve-WorkspaceCache $relative) }
    }
    Write-Host 'Cache path preflight passed; no cleaner or deletion was run.'
    return
}
# Run at a phase boundary. Never terminate builds or touch another workspace.
if ([Environment]::OSVersion.Platform -eq [PlatformID]::Win32NT) {
    $running = Get-Process -Name cargo, rustc, go -ErrorAction SilentlyContinue
    if ($running) { throw 'A Cargo/Rust/Go process is running; wait for it before cleaning.' }
}
foreach ($relative in $cachePaths) {
    $candidate = $resolvedCaches[$relative]
    if (-not $candidate) { continue }
    $cargoCommand = Get-Command cargo -ErrorAction Stop
    Write-Host "Cleaning generated Cargo output: $candidate"
    & $cargoCommand.Source clean --manifest-path (Join-Path $repoRoot 'Cargo.toml') --target-dir $candidate
    if ($LASTEXITCODE -ne 0) { throw "Cargo clean failed: $relative" }
}
# Go's build cache is also reproducible; retain downloaded modules/toolchains.
if ($goCache) {
    $goCommand = Get-Command go -ErrorAction SilentlyContinue
    $goExecutable = if ($goCommand) { $goCommand.Source } else { Join-Path $repoRoot '.packaging/tools/go/bin/go.exe' }
    if (-not (Test-Path -LiteralPath $goExecutable -PathType Leaf)) { throw 'Go build cache exists but no Go cleaner is available.' }
    $previousGoCache = $env:GOCACHE
    try {
        $env:GOCACHE = $goCache
        Write-Host "Cleaning generated Go output: $goCache"
        & $goExecutable clean -cache
        if ($LASTEXITCODE -ne 0) { throw 'Go clean failed.' }
    } finally {
        $env:GOCACHE = $previousGoCache
    }
}

# Android's generated application intermediates survive Cargo clean. Use its
# own offline clean task, bounded to this checkout, without stopping daemons
# belonging to other projects or touching downloaded SDKs/signing material.
if ($androidOutput) {
    Write-Host "Cleaning generated Android application output: $androidOutput"
    & $androidWrapper -p $androidProject --offline --no-daemon --max-workers=2 :app:clean
    if ($LASTEXITCODE -ne 0) { throw 'Android application clean failed; generated output was retained.' }
}

# Source/log archives live under .packaging/archives. These are reproducible
# package, frontend and test outputs, not archive inputs or dependency stores.
foreach ($relative in $generatedPaths) {
    $generatedOutput = $resolvedCaches[$relative]
    if (-not $generatedOutput) { continue }
    $linkedChildren = @(Get-ChildItem -LiteralPath $generatedOutput -Recurse -Force -Attributes ReparsePoint)
    if ($linkedChildren.Count -ne 0) { throw "Generated output contains a reparse point: $generatedOutput" }
    Write-Host "Removing reproducible package/frontend/test output: $generatedOutput"
    Remove-Item -LiteralPath $generatedOutput -Recurse -Force
}
