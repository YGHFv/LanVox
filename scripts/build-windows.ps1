[CmdletBinding()]
param([switch]$CheckOnly)
. (Join-Path $PSScriptRoot 'release-common.ps1')
$repo = Split-Path $PSScriptRoot -Parent
$previous = Get-Location
$previousPath = $env:PATH
$scratch = Join-Path $repo ('.packaging/windows-' + [guid]::NewGuid().ToString('N'))
try {
    Set-Location -LiteralPath $repo
    $localNasm = Join-Path $repo '.packaging/tools/nasm-2.16.03'
    if (-not (Get-Command nasm -ErrorAction SilentlyContinue) -and (Test-Path -LiteralPath (Join-Path $localNasm 'nasm.exe'))) {
        $env:PATH = "$localNasm;$env:PATH"
    }
    if (-not (Get-Command nasm -ErrorAction SilentlyContinue)) { throw 'Install NASM and add it to PATH before building: OpenH264 otherwise silently disables x64 SIMD.' }
    if (-not $IsWindows) { throw 'Windows packaging requires a Windows MSVC host.' }
    if (-not (Get-Command cmake -ErrorAction SilentlyContinue)) { throw 'Install CMake 3.16 or newer and add it to PATH for bundled Opus.' }
    $windowsTarget = ((& rustc -vV | Select-String '^host: (.+)$').Matches.Groups[1].Value)
    if (-not $windowsTarget.StartsWith('x86_64-') -or -not $windowsTarget.EndsWith('-windows-msvc')) { throw 'Use an x64 Windows MSVC Rust host.' }
    Invoke-Checked node @('scripts/check-release.mjs')
    $cargoHome = if ($env:CARGO_HOME) { $env:CARGO_HOME } else { Join-Path $env:USERPROFILE '.cargo' }
    $dll = if ($env:EASYTIER_WINDOWS_LIB_DIR) { Join-Path $env:EASYTIER_WINDOWS_LIB_DIR 'Packet.dll' } else {
        Get-ChildItem -LiteralPath (Join-Path $cargoHome 'registry/src') -Directory | ForEach-Object {
            Join-Path $_.FullName 'easytier-2.0.3/third_party/Packet.dll'
        } | Where-Object { Test-Path -LiteralPath $_ } | Select-Object -First 1
    }
    if (-not $dll -or -not (Test-Path -LiteralPath $dll)) { throw 'Packet.dll missing: run cargo fetch --locked, or set EASYTIER_WINDOWS_LIB_DIR.' }
    if ($CheckOnly) { Write-Host 'Windows version and runtime DLL preflight passed.'; return }
    $output = Join-Path $repo 'dist/releases/windows'
    Assert-EmptyReleaseDirectory $output
    New-Item -ItemType Directory -Force -Path $scratch | Out-Null
    $resources = @{}
    $resources[[IO.Path]::GetFullPath($dll)] = 'Packet.dll'
    $overlay = @{ bundle = @{ targets = @('nsis', 'msi'); resources = $resources; windows = @{ webviewInstallMode = @{ type = 'downloadBootstrapper' }; nsis = @{ languages = @('SimpChinese', 'English'); displayLanguageSelector = $true } } } }
    $config = Join-Path $scratch 'windows.json'
    [IO.File]::WriteAllText($config, ($overlay | ConvertTo-Json -Depth 10), [Text.UTF8Encoding]::new($false))
    $started = [DateTime]::UtcNow
    Invoke-Checked pnpm @('--dir', 'apps/desktop', 'tauri', 'build', '--ci', '--target', $windowsTarget, '--bundles', 'nsis,msi', '--config', $config, '--', '--locked')
    $target = if ($env:CARGO_TARGET_DIR) { [IO.Path]::GetFullPath($env:CARGO_TARGET_DIR) } else { Join-Path $repo 'apps/desktop/src-tauri/target' }
    $bundle = Join-Path $target "$windowsTarget/release/bundle"
    $artifacts = @(Get-ChildItem -LiteralPath $bundle -File -Recurse | Where-Object { $_.Extension -in @('.msi', '.exe') -and $_.LastWriteTimeUtc -ge $started })
    if (-not ($artifacts | Where-Object Extension -eq '.msi') -or -not ($artifacts | Where-Object Extension -eq '.exe')) { throw 'Expected fresh MSI and NSIS installers.' }
    $artifacts | ForEach-Object { Copy-Item -LiteralPath $_.FullName -Destination $output }
    Write-ReleaseChecksums $output 'windows'
    Write-Host "Windows packages: $output"
} finally {
    $env:PATH = $previousPath
    $scratchFull = [IO.Path]::GetFullPath($scratch)
    $packagingRoot = [IO.Path]::GetFullPath((Join-Path $repo '.packaging')) + [IO.Path]::DirectorySeparatorChar
    if (-not $scratchFull.StartsWith($packagingRoot, [StringComparison]::OrdinalIgnoreCase)) { throw 'Unsafe temporary directory.' }
    if (Test-Path -LiteralPath $scratchFull) { Remove-Item -LiteralPath $scratchFull -Recurse -Force }
    Set-Location -LiteralPath $previous.Path
}
