#!/usr/bin/env bash
# After an exact hit of the dependency cache, cargo compiles this crate only.
#   scripts/check-cargo-cache.sh <cargo log> <cache-hit output of rust-cache>
# rust-cache 2.8 deleted every crate with a `-` in its name before the save, so
# each job compiled about 245 crates after a "full match".
set -euo pipefail
log=$1 hit=$2
if [[ "$hit" != true ]]; then
  echo "no exact cache hit ('$hit'): nothing to check"
  exit 0
fi
# Crates whose build script looks at file times can compile again.
max=${MAX_COMPILED:-20}
compiled=$(sed 's/\x1b\[[0-9;]*m//g' "$log" | grep -cE '^ +Compiling ' || true)
echo "exact cache hit, $compiled crates compiled (at most $max)"
if ((compiled > max)); then
  echo "error: the restored cache is incomplete: see the cleanup of Swatinem/rust-cache" >&2
  exit 1
fi
