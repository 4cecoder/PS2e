#!/usr/bin/env bash
# Decide which tests a change needs. Reads changed file names on stdin and
# prints code=true|false and deep=true|false for the Test workflow.
#   --all        everything, whatever changed
#   --self-test  check the rules below
set -euo pipefail

scope() {
  local code=false deep=false f
  while IFS= read -r f || [ -n "$f" ]; do
    case "$f" in
      # The emulated machine, its debugger, and what builds or tests them.
      crates/ps2-core/* | crates/ps2-debug/* | Cargo.toml | Cargo.lock | \
        crates/*/Cargo.toml | .cargo/* | rust-toolchain* | \
        .github/workflows/test.yml | tools/ci_scope.sh)
        code=true deep=true ;;
      "" | docs/* | *.md | LICENSE | .gitignore) ;;
      # Anything unknown counts as code, so a new directory is never skipped.
      *) code=true ;;
    esac
  done
  printf 'code=%s\ndeep=%s\n' "$code" "$deep"
}

check() {
  local want="$1" got
  got=$(printf '%s\n' "${@:2}" | scope | tr '\n' ' ')
  [ "$got" = "$want " ] || { echo "want '$want', got '$got' for: ${*:2}" >&2; exit 1; }
}

case "${1:-}" in
  --all) printf 'code=true\ndeep=true\n' ;;
  --self-test)
    check "code=false deep=false" README.md docs/CLI.md
    check "code=true deep=false" crates/ps2-app/src/control.rs docs/CLI.md
    check "code=true deep=true" crates/ps2-core/src/vif.rs
    check "code=true deep=true" docs/CLI.md crates/ps2-debug/src/lib.rs
    check "code=true deep=true" Cargo.lock
    check "code=true deep=false" some/new/thing.rs
    check "code=false deep=false" ""
    echo ok ;;
  "") scope ;;
  *) echo "usage: ci_scope.sh [--all|--self-test] < changed-files" >&2; exit 2 ;;
esac
