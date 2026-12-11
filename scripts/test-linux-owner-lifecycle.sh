#!/usr/bin/env bash
set -euo pipefail
ROOT=$(git rev-parse --show-toplevel)
cd "$ROOT"
OUT=${LANVOX_OWNER_LIFECYCLE_OUT:-"$ROOT/.packaging/owner-lifecycle-ci-${GITHUB_RUN_ID:-local}-${GITHUB_RUN_ATTEMPT:-1}"}
# All path, symlink, lock and atomic-create checks live in the sole Python
# runner. This shell entrypoint deliberately has no parallel validation logic.
exec python3 -B scripts/run-lifecycle-ci.py \
  --linux-ci-tools-ready \
  --output "$OUT" "$@"