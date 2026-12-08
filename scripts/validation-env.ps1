# Dot-source before local validation. Compiler/SDK discovery remains caller-owned.
$validationRepo = (Resolve-Path -LiteralPath (Split-Path $PSScriptRoot -Parent)).Path
$env:CARGO_BUILD_JOBS = '2'
$env:CARGO_INCREMENTAL = '0'
$env:CARGO_PROFILE_DEV_DEBUG = '0'
$env:CARGO_PROFILE_TEST_DEBUG = '0'
$env:CARGO_TARGET_DIR = Join-Path $validationRepo '.packaging/build-target'
$validationProtoc = Join-Path $validationRepo '.packaging/tools/protoc-26.0-rc1/bin/protoc.exe'
if (Test-Path -LiteralPath $validationProtoc -PathType Leaf) {
    # Compiler tools survive Cargo cache cleanup at phase boundaries.
    $env:PROTOC = $validationProtoc
}

function Assert-LanVoxValidationResources {
    if ([Environment]::OSVersion.Platform -eq [PlatformID]::Win32NT) {
        $validationMemory = Get-CimInstance Win32_OperatingSystem
        if ($validationMemory.FreePhysicalMemory -lt 4MB) {
            throw 'Less than 4 GiB available RAM; wait before starting another build.'
        }
    }
    $validationDrive = [IO.DriveInfo]::new([IO.Path]::GetPathRoot($validationRepo))
    if ($validationDrive.AvailableFreeSpace -lt 20GB) {
        throw 'Less than 20 GiB free disk space; finish active work and clean generated build output.'
    }
}
