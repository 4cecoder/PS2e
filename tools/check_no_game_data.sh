#!/usr/bin/env bash
# Refuse to commit BIOS images, discs, savestates, captures or large binaries.
set -euo pipefail
bad=0
for f in "$@"; do
  [ -f "$f" ] || continue
  lower=$(printf '%s' "$f" | tr '[:upper:]' '[:lower:]')
  case "$lower" in
    *.iso | *.chd | *.cso | *.nvm | *.ps2 | *.sst | *.ps2state | *.zst | *.elf | *.irx | *scph*.bin | captures/* | states/*)
      echo "$f: looks like game or console data (docs/RULES.md, rule 10)" >&2
      bad=1 ;;
    *)
      if [ "$(wc -c < "$f")" -gt 1048576 ]; then
        echo "$f: larger than 1 MiB" >&2
        bad=1
      fi ;;
  esac
done
exit $bad
