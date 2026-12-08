#!/bin/sh
# Upstream 2.0.3 prints its complete config (including network_secret) at startup.
# Validate the fixed Compose secret, then silence core output while preserving
# its actual exit status. Never enable shell tracing in this script.
set -eu
export LC_ALL=C

secret_file=/run/secrets/easytier_cluster_secret

fail() {
    printf '%s\n' "$1" >&2
    exit 1
}

[ -f "$secret_file" ] && [ -r "$secret_file" ] || fail easytier_secret_unavailable
size=$(wc -c 2>/dev/null < "$secret_file") || fail easytier_secret_unavailable
case "$size" in
    ''|*[!0-9[:space:]]*) fail easytier_secret_invalid ;;
esac
[ "$size" -ge 32 ] && [ "$size" -le 512 ] || fail easytier_secret_invalid
# Retain only visible ASCII before command substitution (which may drop NULs or
# trailing newlines), then require exactly the original byte count. Thus no
# removed byte, whitespace or line terminator can silently change a credential.
secret=$(tr -cd '\041-\176' 2>/dev/null < "$secret_file") || fail easytier_secret_unavailable
[ "${#secret}" -eq "$size" ] || fail easytier_secret_invalid

exec easytier-core "$@" --network-secret "$secret" >/dev/null 2>&1
