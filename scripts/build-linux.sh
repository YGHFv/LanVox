#!/usr/bin/env bash
# Stage24A Ubuntu 22.04 x64 Debian package gate.
# No dependency installation, application launch, signing or publication.
set -Eeuo pipefail
umask 022

die() { printf 'Linux packaging: %s\n' "$*" >&2; exit 1; }
case "${1-}" in
  '') check_only=false ;;
  --check-only) check_only=true ;;
  *) die 'Usage: bash scripts/build-linux.sh [--check-only]' ;;
esac
(( $# <= 1 )) || die 'Unexpected arguments.'

[[ "$(uname -s)" == Linux && "$(uname -m)" == x86_64 ]] ||
  die 'Use a native x86_64 Linux host; Windows/MSYS is not a Linux validation host.'
[[ -r /etc/os-release ]] || die 'Missing /etc/os-release.'
# This is a host-owned system file, never an artifact-provided environment file.
. /etc/os-release
[[ "${ID-}" == ubuntu && "${VERSION_ID-}" == 22.04 ]] ||
  die 'Stage24A packages must be built on Ubuntu 22.04 x64.'

for tool in git node pnpm cargo rustc nasm cmake ninja protoc pkg-config \
  dpkg-deb readelf ldd file sha256sum realpath mktemp find awk sed grep rm df free; do
  command -v "$tool" >/dev/null || die "Missing preinstalled tool: $tool"
done
script_dir=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
repo=$(git -C "$script_dir" rev-parse --show-toplevel)
repo=$(realpath -e -- "$repo")
cd -- "$repo"
[[ -f crates/lanvox-core/Cargo.toml && -f apps/desktop/src-tauri/tauri.conf.json ]] ||
  die 'Expected the LanVox checkout.'

workspace_path() {
  local resolved
  resolved=$(realpath -m -- "$1")
  [[ "$resolved" == "$repo/"* ]] || die "Path is outside this checkout: $resolved"
  printf '%s\n' "$resolved"
}
# Fixed paths prevent caller environment from routing outputs to another project.
export CARGO_TARGET_DIR
CARGO_TARGET_DIR=$(workspace_path "$repo/.packaging/build-target")
export CARGO_BUILD_JOBS=2 CARGO_INCREMENTAL=0
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0
export CARGO_TERM_COLOR=never
output=$(workspace_path "$repo/dist/releases/linux")
scratch_parent=$(workspace_path "$repo/.packaging/linux-build")

locks=(Cargo.lock apps/desktop/src-tauri/Cargo.lock apps/desktop/pnpm-lock.yaml)
for lock in "${locks[@]}"; do [[ -f "$lock" ]] || die "Missing lockfile: $lock"; done
before_locks=$(sha256sum -- "${locks[@]}")
scratch=''
finish() {
  local result=$? after_locks resolved_payload
  trap - EXIT
  after_locks=$(sha256sum -- "${locks[@]}") || result=1
  if [[ "$before_locks" != "$after_locks" ]]; then
    printf 'ERROR: lockfile changed; package gate failed. Review the diff; no automatic reset.\n' >&2
    result=1
  fi
  if [[ -n "$scratch" ]]; then
    # Extraction is reproducible; retain text evidence instead of a second
    # package tree. Verify the resolved target before recursive cleanup.
    if [[ -e "$scratch/payload" ]]; then
      resolved_payload=$(realpath -e -- "$scratch/payload") || result=1
      if [[ "$scratch" == "$scratch_parent/gate-"* &&
            "$resolved_payload" == "$scratch/payload" && ! -L "$scratch/payload" ]]; then
        rm -rf -- "$resolved_payload" || result=1
      else
        printf 'Unsafe extraction cleanup path; output retained.\n' >&2
        result=1
      fi
    fi
    printf 'Local Linux gate evidence retained at %s\n' "$scratch"
  fi
  exit "$result"
}
trap finish EXIT

[[ "$(rustc --version | awk '{print $2}')" == 1.92.0 ]] || die 'Use Rust 1.92.0.'
[[ "$(rustc -vV | sed -n 's/^host: //p')" == x86_64-unknown-linux-gnu ]] ||
  die 'Use the native x86_64-unknown-linux-gnu Rust toolchain.'
[[ "$(node --version)" == v22.* ]] || die 'Use Node.js 22.'
[[ "$(pnpm --version)" == 10.28.0 ]] || die 'Use pnpm 10.28.0.'
for module in webkit2gtk-4.1 gtk+-3.0 alsa openssl ayatana-appindicator3-0.1 librsvg-2.0; do
  pkg-config --exists "$module" || die "Missing native development package: $module"
done
[[ -r /usr/include/google/protobuf/timestamp.proto ]] || die 'Install libprotobuf-dev for the standard protobuf imports.'
protoc_version=$(protoc --version | awk '{print $2}')
[[ "$protoc_version" =~ ^([0-9]+)\.([0-9]+) ]] || die 'Cannot determine protoc version.'
(( BASH_REMATCH[1] > 3 || (BASH_REMATCH[1] == 3 && BASH_REMATCH[2] >= 15) )) ||
  die 'Use protoc 3.15 or newer for proto3 optional fields (CI uses 29.3).'
node scripts/check-release.mjs
printf 'Host: Ubuntu %s / %s\n' "$VERSION_ID" "$(uname -m)"
rustc --version
node --version
pnpm --version
cmake --version
nasm -v
protoc --version
if "$check_only"; then
  printf 'Linux toolchain/version/native dependency preflight passed; no build performed.\n'
  exit 0
fi

available_kib=$(free -k | awk '/^Mem:/ {print $7}')
disk_kib=$(df -Pk -- "$repo" | awk 'END {print $4}')
[[ "$available_kib" =~ ^[0-9]+$ && "$available_kib" -ge 4194304 ]] || die 'Need 4 GiB available RAM.'
[[ "$disk_kib" =~ ^[0-9]+$ && "$disk_kib" -ge 20971520 ]] || die 'Need 20 GiB free disk.'
if [[ -e "$output" ]]; then
  [[ -d "$output" && -z "$(find "$output" -mindepth 1 -maxdepth 1 -print -quit)" ]] ||
    die 'dist/releases/linux must be empty; archive previous results explicitly.'
fi
mkdir -p -- "$scratch_parent" "$CARGO_TARGET_DIR" "$output"
scratch=$(mktemp -d "$scratch_parent/gate-XXXXXXXX")
printf '%s\n' "$before_locks" > "$scratch/source-locks.sha256"
git rev-parse HEAD > "$scratch/source-head.txt"
git status --short > "$scratch/source-status.txt"
printf 'Ubuntu %s x86_64\n' "$VERSION_ID" > "$scratch/platform.txt"
version=$(node -p 'JSON.parse(require("node:fs").readFileSync("apps/desktop/src-tauri/tauri.conf.json", "utf8")).version')
[[ "$version" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] || die 'Unexpected package version.'

# Ubuntu22.04 CPAL uses libasound.so.2: keep its package dependency explicit.
# Tauri also appends its GTK/WebKit runtime dependencies. Inspect them below.
printf '%s\n' '{"bundle":{"linux":{"deb":{"depends":["libasound2"]}}}}' > "$scratch/linux.json"
touch "$scratch/build-start"
# No install here: CI/caller performs pnpm install --frozen-lockfile beforehand.
# Tauri beforeBuildCommand performs the single production frontend build.
pnpm --dir apps/desktop tauri build --ci --target x86_64-unknown-linux-gnu \
  --bundles deb --config "$scratch/linux.json" -- --locked
[[ "$before_locks" == "$(sha256sum -- "${locks[@]}")" ]] || die 'Lockfile drift after build.'

bundle="$CARGO_TARGET_DIR/x86_64-unknown-linux-gnu/release/bundle/deb"
[[ -d "$bundle" ]] || die 'Tauri did not create a Debian bundle directory.'
mapfile -d '' packages < <(find "$bundle" -maxdepth 1 -type f -name '*.deb' -newer "$scratch/build-start" -print0)
(( ${#packages[@]} == 1 )) || die 'Expected exactly one fresh x64 Debian package.'
deb=${packages[0]}
dpkg-deb --info "$deb" > "$scratch/deb-info.txt"
dpkg-deb --contents "$deb" > "$scratch/deb-contents.txt"
package=$(dpkg-deb --field "$deb" Package)
arch=$(dpkg-deb --field "$deb" Architecture)
deb_version=$(dpkg-deb --field "$deb" Version)
depends=$(dpkg-deb --field "$deb" Depends)
# Frozen from Ubuntu22.04 CI48332953794's real Tauri Debian bundle.
[[ "$package" == lan-vox ]] || die "Unexpected package name: $package"
[[ "$arch" == amd64 && "$deb_version" == "$version" ]] || die 'Debian version/architecture mismatch.'
[[ -n "$depends" ]] || die 'Missing Debian runtime dependencies.'
for dependency in libasound2 libgtk-3-0 libwebkit2gtk-4.1-0; do
  [[ ",$depends," =~ (^|[,\|])[[:space:]]*$dependency([[:space:]\(,\|]|$) ]] ||
    die "Debian control lacks expected runtime dependency: $dependency"
done
printf 'Package: %s\nVersion: %s\nArchitecture: %s\nDepends: %s\nApp-ID: com.ygvlive.lanvox\n' \
  "$package" "$deb_version" "$arch" "$depends" > "$scratch/package-metadata.txt"

payload="$scratch/payload"
mkdir -- "$payload"
dpkg-deb --extract "$deb" "$payload"
# Opt-in lifecycle/FD diagnostics must never enter the ordinary product package.
for fixture in lanvox-owner-lifecycle-fixture lanvox-fd-import-fixture; do
  [[ ! -e "$payload/usr/bin/$fixture" && ! -L "$payload/usr/bin/$fixture" ]] ||
    die "Diagnostic fixture unexpectedly packaged: $fixture"
done
binary="$payload/usr/bin/lanvox-desktop"
[[ -f "$binary" && ! -L "$binary" && -x "$binary" ]] || die 'Expected packaged usr/bin/lanvox-desktop executable.'
readelf --file-header "$binary" > "$scratch/elf-header.txt"
[[ "$(file -b -- "$binary")" == *'ELF 64-bit LSB'*'x86-64'* ]] || die 'Payload is not an x86_64 ELF executable.'
readelf --dynamic "$binary" > "$scratch/elf-dynamic.txt"
grep -q '(NEEDED)' "$scratch/elf-dynamic.txt" || die 'Missing ELF dynamic dependencies.'
# ldd only runs on the executable built by this checkout, never arbitrary input.
LC_ALL=C ldd "$binary" > "$scratch/ldd.txt" 2>&1 || die 'Runtime dependency inspection failed.'
! grep -q 'not found' "$scratch/ldd.txt" || die 'Unresolved native runtime libraries.'

mapfile -d '' desktops < <(find "$payload/usr/share/applications" -maxdepth 1 -type f -name '*.desktop' -print0)
(( ${#desktops[@]} == 1 )) || die 'Expected exactly one application desktop entry.'
[[ "${desktops[0]}" == "$payload/usr/share/applications/LanVox.desktop" ]] || die 'Unexpected desktop entry filename.'
grep -qx 'Type=Application' "${desktops[0]}" || die 'Invalid desktop entry type.'
grep -qx 'Name=LanVox' "${desktops[0]}" || die 'Desktop application name mismatch.'
grep -Eq '^Exec=(/usr/bin/)?lanvox-desktop([[:space:]]|$)' "${desktops[0]}" || die 'Desktop Exec does not launch LanVox.'
icon=$(sed -n 's/^Icon=//p' "${desktops[0]}")
[[ "$icon" == lanvox-desktop ]] || die 'Unexpected desktop icon name.'
[[ -n "$(find "$payload/usr/share/icons" -type f \( -name "$icon.png" -o -name "$icon.svg" \) -print -quit)" ]] ||
  die 'Desktop icon not present in package.'
cp -- "${desktops[0]}" "$scratch/application.desktop"

# Copy only after package and dependency gates pass. Never overwrite old output.
destination="$output/$(basename -- "$deb")"
[[ ! -e "$destination" ]] || die 'Output package already exists.'
cp -- "$deb" "$destination"
cp -- "$scratch/package-metadata.txt" "$output/package-metadata.txt"
(cd -- "$output" && sha256sum -- "$(basename -- "$deb")" package-metadata.txt > SHA256SUMS)
(cd -- "$output" && sha256sum --check SHA256SUMS)
printf 'Validated local Debian package: %s\nNo application launch or publication performed.\n' "$destination"
