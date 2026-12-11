#!/usr/bin/env bash
# Opt-in payload-only packaging. No install, launch, signing, upload or product enable.
set -Eeuo pipefail
umask 022
die() { printf 'Capture package: %s\n' "$*" >&2; exit 1; }
(( $# == 0 )) || die 'Usage: bash scripts/build-linux-capture-package.sh'
script_dir=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
repo=$(git -C "$script_dir" rev-parse --show-toplevel)
repo=$(realpath -e -- "$repo")
cd -- "$repo"
bash scripts/build-linux.sh --check-only
for tool in python3 install sha256sum readelf dpkg-deb pkg-config; do
  command -v "$tool" >/dev/null || die "Missing preinstalled tool: $tool"
done
pkg-config --atleast-version=0.3.48 libpipewire-0.3 || die 'Need PipeWire >=0.3.48 headers/link metadata.'
pkg-config --exists libspa-0.2 || die 'Need SPA development headers.'
[[ "$(free -k | awk '/^Mem:/ {print $7}')" -ge 4194304 ]] || die 'Need 4GiB available RAM.'
[[ "$(df -Pk -- "$repo" | awk 'END {print $4}')" -ge 20971520 ]] || die 'Need 20GiB free disk.'
export CARGO_TARGET_DIR="$repo/.packaging/build-target"
export CARGO_BUILD_JOBS=2 CARGO_INCREMENTAL=0 CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0
export CARGO_TERM_COLOR=never
locks=(Cargo.lock apps/desktop/src-tauri/Cargo.lock apps/desktop/pnpm-lock.yaml)
before_locks=$(sha256sum -- "${locks[@]}")
finish() {
  local result=$?
  trap - EXIT
  [[ "$before_locks" == "$(sha256sum -- "${locks[@]}")" ]] || result=1
  printf 'Capture package gate evidence retained: %s\n' "${scratch:-not-created}"
  exit "$result"
}
trap finish EXIT
config=apps/desktop/src-tauri/src/native/capture-client.conf
config_sha=566de6632aa1ce6cf0d7ecad736b9052e4dcb4603c36ea801bb3b8d085626e73
[[ "$(git show "HEAD:$config" | sha256sum | awk '{print $1}')" == "$config_sha" ]] ||
  die 'Committed config blob must contain the exact frozen 430 LF bytes.'
[[ "$(sha256sum -- "$config" | awk '{print $1}')" == "$config_sha" ]] || die 'Working config differs from exact blob.'
[[ "$(git check-attr eol -- "$config")" == "$config: eol: lf" ]] || die 'Missing exact LF attribute.'
parent="$repo/.packaging/linux-capture-package"
[[ ! -L "$repo/.packaging" && ! -L "$parent" && ! -L "$CARGO_TARGET_DIR" ]] || die 'Scratch roots must not be symlinks.'
[[ "$(realpath -m -- "$parent")" == "$parent" &&
   "$(realpath -m -- "$CARGO_TARGET_DIR")" == "$CARGO_TARGET_DIR" ]] || die 'Scratch paths must remain inside checkout.'
mkdir -p -- "$parent" "$CARGO_TARGET_DIR"
scratch=$(mktemp -d "$parent/gate-XXXXXXXX")
[[ "$(realpath -e -- "$scratch")" == "$parent/gate-"* ]] || die 'Unexpected scratch resolution.'
printf '%s\n' "$before_locks" > "$scratch/source-locks.sha256"
git rev-parse HEAD > "$scratch/source-head.txt"
git status --short > "$scratch/source-status.txt"
python3 -B - "$repo" "$scratch/source-identity.json" <<'PY'
import hashlib,json,pathlib,subprocess,sys
root=pathlib.Path(sys.argv[1])
records=[]
for raw in subprocess.check_output(['git','ls-files','--stage','-z'],cwd=root).split(b'\0'):
    if not raw:
        continue
    metadata,name=raw.split(b'\t',1)
    mode,blob,stage=metadata.decode('ascii').split()
    name=name.decode('utf-8')
    path=root/name
    if stage!='0' or mode not in {'100644','100755'} or path.is_symlink() or not path.is_file():
        raise SystemExit('Unexpected source index entry: '+name)
    records.append({'path':name,'index_blob':blob,'mode':mode,
                    'sha256':hashlib.sha256(path.read_bytes()).hexdigest()})
pathlib.Path(sys.argv[2]).write_text(json.dumps({'schema':1,'files':records},indent=2)+'\n',encoding='utf-8')
PY
# One helper-only native link; no fixture or product route features.
cargo build --manifest-path apps/desktop/src-tauri/Cargo.toml --locked --release \
  --target x86_64-unknown-linux-gnu --no-default-features \
  --features native-capture-helper --bin lanvox-linux-capture-helper
install -m 0755 -- "$CARGO_TARGET_DIR/x86_64-unknown-linux-gnu/release/lanvox-linux-capture-helper" "$scratch/helper"
install -m 0644 -- "$config" "$scratch/capture-client.conf"
python3 -B - "$scratch" <<'PY'
import json,pathlib,sys
p=pathlib.Path(sys.argv[1])
overlay={"bundle":{"linux":{"deb":{
    "depends":["libasound2","libpipewire-0.3-0 (>= 0.3.48)","libpipewire-0.3-modules","libspa-0.2-modules"],
    "files":{"/usr/bin/lanvox-linux-capture-helper":str(p/"helper"),
             "/usr/share/lanvox/pipewire/capture-client.conf":str(p/"capture-client.conf")}}}}}
(p/"overlay.json").write_text(json.dumps(overlay)+"\n",encoding="utf-8")
PY
touch "$scratch/gui-build-start"
# Defaults exclude all required-feature helper/fixture bins. The overlay carries
# the previously built helper as a custom file; GUI receives no PW build feature.
pnpm --dir apps/desktop tauri build --ci --target x86_64-unknown-linux-gnu \
  --bundles deb --config "$scratch/overlay.json" -- --locked
[[ "$before_locks" == "$(sha256sum -- "${locks[@]}")" ]] || die 'Lockfile drift.'
bundle="$CARGO_TARGET_DIR/x86_64-unknown-linux-gnu/release/bundle/deb"
find "$bundle" -maxdepth 1 -type f -name '*.deb' -newer "$scratch/gui-build-start" -print0 > "$scratch/fresh-packages.list"
mapfile -d '' packages < "$scratch/fresh-packages.list"
(( ${#packages[@]} == 1 )) || die 'Need exactly one fresh Debian package.'
install -m 0644 -- "${packages[0]}" "$scratch/candidate.deb"
python3 -B scripts/check-linux-capture-package.py "$scratch/candidate.deb" "$scratch/helper" "$scratch"
printf 'Payload gate complete; product remains disabled. Package: %s\n' "$scratch/candidate.deb"
