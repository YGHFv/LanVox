[CmdletBinding()]
param()
Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'workspace-cache-path.ps1')
$repo = (Resolve-Path -LiteralPath (Split-Path $PSScriptRoot -Parent)).Path
$scratchRoot = Join-Path $repo '.packaging/cache-path-tests'
$scratch = Join-Path $scratchRoot ([guid]::NewGuid().ToString('N'))
$fixture = Join-Path $scratch 'workspace'
$outside = Join-Path $scratch 'workspace-sibling'
$checks = 0
function Assert-Equal($Actual, $Expected) {
    if ($Actual -cne $Expected) { throw "Unexpected path result: $Actual" }
    $script:checks++
}
function Assert-Rejected([scriptblock] $Action, [string] $ExpectedMessage) {
    try { & $Action } catch {
        if ($_.Exception.Message -notlike "*$ExpectedMessage*") { throw }
        $script:checks++
        return
    }
    throw 'Unsafe path was accepted.'
}
try {
    New-Item -ItemType Directory -Force -Path (Join-Path $fixture 'target'), $outside | Out-Null
    $wrapper = Join-Path $fixture 'gradlew.bat'
    [IO.File]::WriteAllText($wrapper, '@exit /b 0')
    Assert-Equal (Resolve-LanVoxWorkspaceCachePath $fixture 'gradlew.bat') $wrapper
    Assert-Equal (Resolve-LanVoxWorkspaceCachePath $fixture 'target') (Join-Path $fixture 'target')
    Assert-Equal (Resolve-LanVoxWorkspaceCachePath $fixture 'missing/cache') $null
    Assert-Equal (Resolve-LanVoxWorkspaceCachePath $fixture 'target/../gradlew.bat') $wrapper
    Assert-Rejected { Resolve-LanVoxWorkspaceCachePath $fixture '.' } 'escapes workspace'
    Assert-Rejected { Resolve-LanVoxWorkspaceCachePath $fixture '../workspace-sibling' } 'escapes workspace'
    $link = Join-Path $fixture 'linked'
    $linkType = if ($IsWindows) { 'Junction' } else { 'SymbolicLink' }
    New-Item -ItemType $linkType -Path $link -Target $outside | Out-Null
    [IO.File]::WriteAllText((Join-Path $outside 'gradlew.bat'), '@exit /b 0')
    Assert-Rejected { Resolve-LanVoxWorkspaceCachePath $fixture 'linked' } 'reparse point'
    Assert-Rejected { Resolve-LanVoxWorkspaceCachePath $fixture 'linked/gradlew.bat' } 'reparse point'
    Assert-Rejected { Resolve-LanVoxWorkspaceCachePath $fixture 'linked/missing/cache' } 'reparse point'
    Assert-Rejected { Resolve-LanVoxWorkspaceCachePath $link 'gradlew.bat' } 'reparse point'
    # Remove only the fixture link itself before recursive fixture cleanup.
    [IO.Directory]::Delete($link)
    # Run the real cleaner in an isolated mini-workspace. CheckOnly must keep
    # both Cargo and frontend sentinels and inspect a real wrapper file.
    $fixtureScripts = Join-Path $fixture 'scripts'
    $android = Join-Path $fixture 'apps/desktop/src-tauri/gen/android'
    New-Item -ItemType Directory -Force -Path $fixtureScripts, (Join-Path $fixture 'crates/lanvox-core'), (Join-Path $android 'app/build'), (Join-Path $fixture 'apps/desktop/dist') | Out-Null
    foreach ($name in @('clean-build-cache.ps1', 'workspace-cache-path.ps1')) {
        Copy-Item -LiteralPath (Join-Path $PSScriptRoot $name) -Destination $fixtureScripts
    }
    [IO.File]::WriteAllText((Join-Path $fixture 'crates/lanvox-core/Cargo.toml'), '# fixture')
    $actualWrapper = Join-Path $android $(if ($IsWindows) { 'gradlew.bat' } else { 'gradlew' })
    [IO.File]::WriteAllText($actualWrapper, 'DO NOT EXECUTE')
    $sentinels = @((Join-Path $fixture 'target/keep.txt'), (Join-Path $fixture 'apps/desktop/dist/keep.txt'))
    foreach ($sentinel in $sentinels) { [IO.File]::WriteAllText($sentinel, 'keep') }
    & (Join-Path $fixtureScripts 'clean-build-cache.ps1') -CheckOnly | Out-Null
    foreach ($sentinel in $sentinels) { Assert-Equal ([IO.File]::ReadAllText($sentinel)) 'keep' }
    Remove-Item -LiteralPath $actualWrapper
    # Without CheckOnly the same invalid plan must fail before Cargo clean.
    Assert-Rejected { & (Join-Path $fixtureScripts 'clean-build-cache.ps1') } 'wrapper is missing'
    foreach ($sentinel in $sentinels) { Assert-Equal ([IO.File]::ReadAllText($sentinel)) 'keep' }
    Write-Host "$checks cache path checks passed (file/directory/missing/escape/reparse)."
} finally {
    $fullScratch = [IO.Path]::GetFullPath($scratch)
    if (-not $fullScratch.StartsWith([IO.Path]::GetFullPath($scratchRoot) + [IO.Path]::DirectorySeparatorChar, [StringComparison]::Ordinal)) {
        throw 'Unsafe fixture cleanup target.'
    }
    if (Test-Path -LiteralPath $fullScratch) {
        # An interrupted assertion may leave the junction. Unlink it, never
        # recurse across it or any unexpected link.
        $remainingLink = Join-Path $fixture 'linked'
        if (Test-Path -LiteralPath $remainingLink) { [IO.Directory]::Delete($remainingLink) }
        $links = @(Get-ChildItem -LiteralPath $fullScratch -Force -Recurse -Attributes ReparsePoint)
        if ($links.Count) { throw 'Unexpected fixture link; retaining output.' }
        Remove-Item -LiteralPath $fullScratch -Recurse -Force
    }
}
