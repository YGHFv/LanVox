Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

function Invoke-Checked {
    param([string]$File, [string[]]$Arguments)
    & $File @Arguments
    if ($LASTEXITCODE -ne 0) { throw "$File failed (exit $LASTEXITCODE)." }
}

function Write-ReleaseChecksums {
    param([string]$Directory, [string]$Platform)
    $lines = Get-ChildItem -LiteralPath $Directory -File |
        Where-Object { $_.Name -notlike 'SHA256SUMS*' } | Sort-Object Name | ForEach-Object {
            '{0}  {1}' -f (Get-FileHash -LiteralPath $_.FullName -Algorithm SHA256).Hash.ToLowerInvariant(), $_.Name
        }
    [IO.File]::WriteAllText((Join-Path $Directory "SHA256SUMS-$Platform.txt"), ($lines -join "`n") + "`n", [Text.UTF8Encoding]::new($false))
}

function Assert-EmptyReleaseDirectory {
    param([string]$Directory)
    # Refuse stale artifacts instead of silently delivering a previous build.
    if ((Test-Path -LiteralPath $Directory) -and (Get-ChildItem -LiteralPath $Directory -Force | Select-Object -First 1)) {
        throw "Output directory is not empty: $Directory. Archive the previous build first."
    }
    New-Item -ItemType Directory -Force -Path $Directory | Out-Null
}
