[CmdletBinding()]
param()

$ErrorActionPreference = 'Stop'
$repoRoot = (Resolve-Path -LiteralPath (Split-Path $PSScriptRoot -Parent)).Path.TrimEnd('\', '/')
if (-not (Test-Path -LiteralPath (Join-Path $repoRoot 'crates/lanvox-core/Cargo.toml'))) {
    throw 'Expected the LanVox workspace; refusing to clean another project.'
}

# Run at a phase boundary. Never terminate builds or touch another workspace.
if ([Environment]::OSVersion.Platform -eq [PlatformID]::Win32NT) {
    $running = Get-Process -Name cargo, rustc -ErrorAction SilentlyContinue
    if ($running) { throw 'A Cargo/Rust process is running; wait for it before cleaning.' }
}
$cargoCommand = Get-Command cargo -ErrorAction Stop
$cachePaths = @('target', 'apps/desktop/src-tauri/target', '.packaging/build-target')
foreach ($relative in $cachePaths) {
    $candidate = [IO.Path]::GetFullPath((Join-Path $repoRoot $relative))
    $separator = [IO.Path]::DirectorySeparatorChar
    if (-not $candidate.StartsWith($repoRoot + $separator, [StringComparison]::OrdinalIgnoreCase)) {
        throw "Cache path escapes workspace: $candidate"
    }
    if (-not (Test-Path -LiteralPath $candidate)) { continue }
    $ancestor = Get-Item -LiteralPath $candidate -Force
    while ($ancestor.FullName -ne $repoRoot) {
        if ($ancestor.Attributes -band [IO.FileAttributes]::ReparsePoint) {
            throw "Cache path traverses a reparse point: $($ancestor.FullName)"
        }
        $ancestor = $ancestor.Parent
        if (-not $ancestor) { throw 'Cache path has no workspace ancestor.' }
    }
    Write-Host "Cleaning generated Cargo output: $candidate"
    & $cargoCommand.Source clean --manifest-path (Join-Path $repoRoot 'Cargo.toml') --target-dir $candidate
    if ($LASTEXITCODE -ne 0) { throw "Cargo clean failed: $relative" }
}
