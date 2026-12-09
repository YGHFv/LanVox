[CmdletBinding()]
param()

$ErrorActionPreference = 'Stop'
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

# Run at a phase boundary. Never terminate builds or touch another workspace.
if ([Environment]::OSVersion.Platform -eq [PlatformID]::Win32NT) {
    $running = Get-Process -Name cargo, rustc, go -ErrorAction SilentlyContinue
    if ($running) { throw 'A Cargo/Rust/Go process is running; wait for it before cleaning.' }
}
$cargoCommand = Get-Command cargo -ErrorAction Stop
function Resolve-WorkspaceCache([string] $relative) {
    $candidate = [IO.Path]::GetFullPath((Join-Path $repoRoot $relative))
    $separator = [IO.Path]::DirectorySeparatorChar
    if (-not $candidate.StartsWith($repoRoot + $separator, [StringComparison]::OrdinalIgnoreCase)) {
        throw "Cache path escapes workspace: $candidate"
    }
    if (-not (Test-Path -LiteralPath $candidate)) { return $null }
    $ancestor = Get-Item -LiteralPath $candidate -Force
    while ($ancestor.FullName -ne $repoRoot) {
        if ($ancestor.Attributes -band [IO.FileAttributes]::ReparsePoint) {
            throw "Cache path traverses a reparse point: $($ancestor.FullName)"
        }
        $ancestor = $ancestor.Parent
        if (-not $ancestor) { throw 'Cache path has no workspace ancestor.' }
    }
    return $candidate
}
$cachePaths = @('target', 'apps/desktop/src-tauri/target', '.packaging/build-target', '.packaging/probes/opus-native/target')
foreach ($relative in $cachePaths) {
    $candidate = Resolve-WorkspaceCache $relative
    if (-not $candidate) { continue }
    Write-Host "Cleaning generated Cargo output: $candidate"
    & $cargoCommand.Source clean --manifest-path (Join-Path $repoRoot 'Cargo.toml') --target-dir $candidate
    if ($LASTEXITCODE -ne 0) { throw "Cargo clean failed: $relative" }
}
# Go's build cache is also reproducible; retain downloaded modules/toolchains.
$goCache = Resolve-WorkspaceCache '.packaging/go-cache'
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
$androidOutput = Resolve-WorkspaceCache 'apps/desktop/src-tauri/gen/android/app/build'
if ($androidOutput) {
    $androidProject = Resolve-WorkspaceCache 'apps/desktop/src-tauri/gen/android'
    $androidWrapperName = if ([Environment]::OSVersion.Platform -eq [PlatformID]::Win32NT) { 'gradlew.bat' } else { 'gradlew' }
    $androidWrapper = Resolve-WorkspaceCache "apps/desktop/src-tauri/gen/android/$androidWrapperName"
    if (-not $androidWrapper) { throw 'Android output exists but the workspace Gradle wrapper is missing.' }
    Write-Host "Cleaning generated Android application output: $androidOutput"
    & $androidWrapper -p $androidProject --offline --no-daemon --max-workers=2 :app:clean
    if ($LASTEXITCODE -ne 0) { throw 'Android application clean failed; generated output was retained.' }
}

# Source/log archives live under .packaging/archives. These are reproducible
# package, frontend and test outputs, not archive inputs or dependency stores.
foreach ($relative in @('dist/releases', 'apps/desktop/dist', 'apps/desktop/test-results', 'apps/desktop/playwright-report')) {
    $generatedOutput = Resolve-WorkspaceCache $relative
    if (-not $generatedOutput) { continue }
    $linkedChildren = @(Get-ChildItem -LiteralPath $generatedOutput -Recurse -Force -Attributes ReparsePoint)
    if ($linkedChildren.Count -ne 0) { throw "Generated output contains a reparse point: $generatedOutput" }
    Write-Host "Removing reproducible package/frontend/test output: $generatedOutput"
    Remove-Item -LiteralPath $generatedOutput -Recurse -Force
}
