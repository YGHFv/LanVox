# Shared by the cleaner and its isolated filesystem regression checks.
function Resolve-LanVoxWorkspaceCachePath([string] $WorkspaceRoot, [string] $RelativePath) {
    $root = (Resolve-Path -LiteralPath $WorkspaceRoot -ErrorAction Stop).Path.TrimEnd('\', '/')
    $candidate = [IO.Path]::GetFullPath((Join-Path $root $RelativePath))
    $comparison = if ($IsWindows) { [StringComparison]::OrdinalIgnoreCase } else { [StringComparison]::Ordinal }
    if (-not $candidate.StartsWith($root + [IO.Path]::DirectorySeparatorChar, $comparison)) {
        throw "Cache path escapes workspace: $candidate"
    }
    # Validate existing ancestors even when the final cache does not exist.
    $cursor = $candidate
    while ($cursor) {
        $item = Get-Item -LiteralPath $cursor -Force -ErrorAction SilentlyContinue
        if ($item -and ($item.Attributes -band [IO.FileAttributes]::ReparsePoint)) {
            throw "Cache path traverses a reparse point: $cursor"
        }
        # FileInfo has Directory, not Parent. Path traversal works for both
        # files (including gradlew.bat) and directories, through the volume root.
        $cursor = [IO.Path]::GetDirectoryName($cursor)
    }
    if (-not (Test-Path -LiteralPath $candidate)) { return $null }
    return $candidate
}
