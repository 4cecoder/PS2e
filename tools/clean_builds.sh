#!/usr/bin/env bash
# List the build directories of this repository and its worktrees by size.
#   --apply       delete those not used in the last 7 days
#   --days <n>    use another limit
# Only directories named `target` that Cargo marked as its own are touched.
set -euo pipefail
apply=false days=7
while [ $# -gt 0 ]; do
  case "$1" in
    --apply) apply=true ;;
    --days)
      days="${2:-}"
      case "$days" in "" | *[!0-9]*) echo "--days needs a number" >&2; exit 2 ;; esac
      shift ;;
    *) echo "usage: clean_builds.sh [--apply] [--days <n>]" >&2; exit 2 ;;
  esac
  shift
done

git worktree list --porcelain | sed -n 's/^worktree //p' | while IFS= read -r tree; do
  dir="$tree/target"
  [ -f "$dir/CACHEDIR.TAG" ] && [ ! -L "$dir" ] || continue
  size=$(du -sh "$dir" | cut -f1)
  # Cargo touches files in here on every build.
  if [ -n "$(find "$dir" -maxdepth 3 -mtime "-$days" -print -quit)" ]; then
    echo "$size  in use  $dir"
  elif $apply; then
    rm -rf "$dir"
    echo "$size  deleted $dir"
  else
    echo "$size  old     $dir"
  fi
done
