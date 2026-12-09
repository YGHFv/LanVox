#!/usr/bin/env bash
# Real native storage tests only against this script's private bus/keyring.
# Install prerequisites separately; never contact the caller's desktop session.
set -Eeuo pipefail
umask 077

die() { printf 'Linux vault fixture: %s\n' "$*" >&2; exit 1; }
[[ "$(uname -s)" == Linux ]] || die 'Use a native Linux host.'
for tool in git realpath mktemp python3 dbus-run-session dbus-send gnome-keyring-daemon cargo timeout awk free df tee grep rm sleep; do
  command -v "$tool" >/dev/null || die "Missing preinstalled tool: $tool"
done
script=$(realpath -e -- "${BASH_SOURCE[0]}")
repo=$(git -C "$(dirname -- "$script")" rev-parse --show-toplevel)
repo=$(realpath -e -- "$repo")
parent="$repo/.packaging/linux-vault-tests"
[[ "$(realpath -m -- "$parent")" == "$repo/.packaging/linux-vault-tests" ]] || die 'Fixture parent escaped checkout.'
[[ "$(realpath -m -- "$repo/.packaging/build-target")" == "$repo/.packaging/build-target" ]] || die 'Cargo target escaped checkout.'
# Keep the installed toolchain/cache readable while isolating application HOME.
export CARGO_HOME="${CARGO_HOME:-$HOME/.cargo}"
export RUSTUP_HOME="${RUSTUP_HOME:-$HOME/.rustup}"

if [[ "${1-}" != --inside ]]; then
  (( $# == 0 )) || die 'No arguments are accepted.'
  mkdir -p -- "$parent"
  [[ "$(realpath -e -- "$parent")" == "$repo/.packaging/linux-vault-tests" ]] || die 'Fixture parent escaped checkout.'
  fixture=$(mktemp -d "$parent/fixture-XXXXXXXX")
  cleanup_fixture() {
    local result=$? resolved
    trap - EXIT
    resolved=$(realpath -e -- "$fixture") || exit 1
    if [[ -e "$fixture/daemon-cleanup-pending" ]]; then
      printf 'Owned daemon cleanup unconfirmed; fixture retained: %s\n' "$fixture" >&2
      if [[ "$result" == 0 ]]; then result=1; fi
      exit "$result"
    fi
    if [[ "$resolved" == "$parent/fixture-"* && "$resolved" == "$fixture" && ! -L "$fixture" ]]; then
      rm -rf -- "$resolved" || result=1
    else
      printf 'Unsafe fixture cleanup path; retained.\n' >&2
      result=1
    fi
    exit "$result"
  }
  trap cleanup_fixture EXIT
  trap 'exit 130' INT
  trap 'exit 143' TERM
  mkdir -p -- "$fixture/home" "$fixture/config" "$fixture/cache" "$fixture/data" "$fixture/runtime/keyring"
  printf '%s\n' 'LanVox isolated vault test fixture v1' > "$fixture/fixture-marker"
  # No servicedir/standard_session_servicedirs/include: activation cannot start
  # the login user's service when the absent-service regression runs first.
  python3 - "$fixture" <<'PY'
import pathlib
import sys
from xml.sax.saxutils import escape
root = pathlib.Path(sys.argv[1])
address = f"unix:path={root}/bus"
if len(str(root / "bus").encode()) >= 104:
    raise SystemExit("Fixture Unix socket path is too long")
config = f'''<busconfig><type>session</type><listen>{escape(address)}</listen>
<auth>EXTERNAL</auth><policy context="default"><allow own="*"/>
<allow send_destination="*"/><allow receive_sender="*"/></policy></busconfig>'''
(root / "bus.conf").write_text(config, encoding="utf-8")
PY
  # env -u discards inherited addresses before the new session creates its own.
  env -u DBUS_SESSION_BUS_ADDRESS -u DBUS_STARTER_ADDRESS -u DBUS_STARTER_BUS_TYPE \
    -u GNOME_KEYRING_CONTROL -u GNOME_KEYRING_PID -u SSH_AUTH_SOCK \
    HOME="$fixture/home" XDG_CONFIG_HOME="$fixture/config" XDG_CACHE_HOME="$fixture/cache" \
    XDG_DATA_HOME="$fixture/data" XDG_RUNTIME_DIR="$fixture/runtime" \
    XDG_CONFIG_DIRS="$fixture/config" XDG_DATA_DIRS="$fixture/data" \
    dbus-run-session --config-file="$fixture/bus.conf" -- bash "$script" --inside "$fixture"
  exit 0
fi

(( $# == 2 )) || die 'Invalid internal invocation.'
fixture=$(realpath -e -- "$2")
[[ "$fixture" == "$parent/fixture-"* && ! -L "$2" && -f "$fixture/fixture-marker" ]] || die 'Invalid fixture directory.'
[[ "${HOME-}" == "$fixture/home" && "${XDG_RUNTIME_DIR-}" == "$fixture/runtime" ]] || die 'Home/runtime are not isolated.'
[[ "${DBUS_SESSION_BUS_ADDRESS-}" == "unix:path=$fixture/bus"* ]] || die 'Session bus is not isolated.'
export LANVOX_VAULT_TEST_FIXTURE="$fixture"
export CARGO_TARGET_DIR="$repo/.packaging/build-target"
export CARGO_BUILD_JOBS=2 CARGO_INCREMENTAL=0 CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0
cd -- "$repo"
[[ "$(free -k | awk '/^Mem:/ {print $7}')" -ge 4194304 ]] || die 'Need 4 GiB available RAM.'
[[ "$(df -Pk -- "$repo" | awk 'END {print $4}')" -ge 20971520 ]] || die 'Need 20 GiB free disk.'
run_native_test() {
  local test_log
  test_log=$(mktemp "$fixture/test-XXXXXXXX.log")
  timeout --signal=TERM --kill-after=5s 300s \
    cargo test --manifest-path apps/desktop/src-tauri/Cargo.toml --locked \
      "$1" -- --ignored --exact --test-threads=1 --nocapture 2>&1 | tee "$test_log"
  grep -Eq 'test result: ok\. 1 passed; 0 failed;' "$test_log" || die 'Native test filter did not run exactly one passing test.'
}
run_native_test credential_vault::linux_tests::native_missing_service_is_unavailable

python3 - <<'PY'
import os
import signal
if not hasattr(os, "pidfd_open") or not hasattr(signal, "pidfd_send_signal"):
    raise SystemExit("Owned daemon cleanup requires Python pidfd support")
PY
daemon_pid=''
daemon_starttime=''
# /proc stat comm may contain spaces and ')' characters: fields start only
# after the final ') '. Use a pidfd for signals so identity cannot change
# between this check and delivery. Ubuntu 22.04 Python/kernel provide both APIs.
daemon_identity() {
  python3 - "$1" "$daemon_pid" "$daemon_starttime" "$$" <<'PY'
import os
import pathlib
import signal
import sys

action, raw_pid, expected, parent_pid = sys.argv[1:]
pid = int(raw_pid)
fd = None
try:
    fd = os.pidfd_open(pid)
    raw = pathlib.Path(f"/proc/{pid}/stat").read_bytes()
    head, separator, tail = raw.rpartition(b") ")
    fields = tail.split()
    if not separator or not head.startswith(f"{pid} (".encode()) or len(fields) < 20:
        raise ValueError("Invalid owned daemon identity")
    starttime = fields[19].decode("ascii")
    if not starttime.isdecimal() or int(starttime) == 0:
        raise ValueError("Invalid owned daemon starttime")
    if action == "read":
        if fields[1] != parent_pid.encode():
            raise ValueError("Not the launched child")
        print(starttime)
    elif starttime != expected:
        print("Owned daemon identity changed; no signal sent.", file=sys.stderr)
        sys.exit(4)
    elif action == "exec":
        if pathlib.Path(f"/proc/{pid}/exe").resolve(strict=True).name != "gnome-keyring-daemon":
            sys.exit(5)  # Known child has not completed exec yet.
    elif action != "check":
        signal.pidfd_send_signal(fd, {"TERM": signal.SIGTERM, "KILL": signal.SIGKILL}[action])
except (FileNotFoundError, ProcessLookupError):
    sys.exit(3)  # The owned process already exited; no signal is needed.
except (OSError, ValueError, AttributeError, KeyError):
    print("Cannot verify owned daemon identity; no signal sent.", file=sys.stderr)
    sys.exit(4)
finally:
    if fd is not None:
        os.close(fd)
PY
}
cleanup_daemon() {
  local result=$? identity_status reap=false
  trap - EXIT
  if [[ -n "$daemon_pid" && -n "$daemon_starttime" ]]; then
    if daemon_identity TERM; then
      for attempt in {1..20}; do
        if daemon_identity check; then
          sleep 0.1
        else
          identity_status=$?
          if [[ "$identity_status" != 3 && "$result" == 0 ]]; then result=1; fi
          break
        fi
      done
      if daemon_identity KILL; then reap=true; else
        identity_status=$?
        if [[ "$identity_status" == 3 ]]; then reap=true
        elif [[ "$result" == 0 ]]; then result=1; fi
      fi
    else
      identity_status=$?
      if [[ "$identity_status" == 3 ]]; then reap=true
      elif [[ "$result" == 0 ]]; then result=1; fi
    fi
    if "$reap"; then
      wait "$daemon_pid" 2>/dev/null || true
      if ! rm -f -- "$fixture/daemon-cleanup-pending" && [[ "$result" == 0 ]]; then result=1; fi
    fi
  fi
  if [[ -e "$fixture/daemon-cleanup-pending" ]]; then
    printf 'Owned daemon cleanup remains unconfirmed.\n' >&2
    if [[ "$result" == 0 ]]; then result=1; fi
  fi
  exit "$result"
}
trap cleanup_daemon EXIT
trap 'exit 130' INT
trap 'exit 143' TERM
# Synthetic fixture-only unlock input; never obtain a login password or parse
# daemon shell output. --foreground retains ownership of the child process.
printf 'Owned daemon cleanup not yet confirmed.\n' > "$fixture/daemon-cleanup-pending"
printf '%s' 'lanvox-isolated-fixture-only' | \
  gnome-keyring-daemon --foreground --unlock --components=secrets --control-directory="$fixture/runtime/keyring" \
  > "$fixture/keyring.log" 2>&1 &
daemon_pid=$!
# Record the direct child's identity before requiring daemon exec. A stalled
# exec can then be terminated using that same identity during cleanup.
for attempt in {1..20}; do
  if daemon_starttime=$(daemon_identity read 2>/dev/null); then break; fi
  sleep 0.1
done
[[ -n "$daemon_starttime" ]] || die 'Cannot record owned keyring daemon identity.'
exec_ready=false
for attempt in {1..20}; do
  if daemon_identity exec; then exec_ready=true; break; else
    identity_status=$?
    [[ "$identity_status" == 5 ]] || die 'Owned keyring child exited or changed identity before exec.'
  fi
  sleep 0.1
done
"$exec_ready" || die 'Owned keyring child did not complete daemon exec.'
ready=false
for attempt in {1..100}; do
  daemon_identity check || die 'Owned keyring daemon exited or changed identity.'
  owner_pid=$(dbus-send --session --print-reply --dest=org.freedesktop.DBus \
    /org/freedesktop/DBus org.freedesktop.DBus.GetConnectionUnixProcessID \
    string:org.freedesktop.secrets 2>/dev/null | awk '/uint32/ {print $2}') || owner_pid=''
  if [[ "$owner_pid" == "$daemon_pid" ]]; then ready=true; break; fi
  sleep 0.1
done
"$ready" || die 'Private Secret Service owner did not match the owned daemon.'
export LANVOX_VAULT_TEST_DAEMON_PID="$daemon_pid"
export LANVOX_VAULT_TEST_DAEMON_STARTTIME="$daemon_starttime"
run_native_test credential_vault::linux_tests::native_private_keyring_roundtrip_and_boundaries
printf 'Isolated Linux Secret Service native gates passed.\n'
