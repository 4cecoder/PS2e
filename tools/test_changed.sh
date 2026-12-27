#!/usr/bin/env bash
# Test the crates affected by the commits about to be pushed. The pipeline
# runs the deep tests on the other systems.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"

base=$(git rev-parse -q --verify '@{push}' || git rev-parse -q --verify '@{upstream}' ||
  git merge-base HEAD origin/main)
files=$(git diff --name-only "$base" HEAD)
[ "$(printf '%s\n' "$files" | tools/ci_scope.sh | head -1)" = "code=true" ] || {
  echo "no code changed"
  exit 0
}

if printf '%s\n' "$files" | grep -qE '^(crates/ps2-core/|Cargo\.|\.cargo/)'; then
  set -- --workspace
else
  # Nothing depends on ps2-app, and only ps2-app depends on ps2-debug.
  set -- -p ps2-app
  if printf '%s\n' "$files" | grep -q '^crates/ps2-debug/'; then set -- "$@" -p ps2-debug; fi
fi
# The skipped test measures time and fails when the machine is busy.
exec cargo test --profile ci --locked "$@" -- --skip deinterlace_full_frame_cost
