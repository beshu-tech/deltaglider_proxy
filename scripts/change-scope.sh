#!/usr/bin/env bash
# Which part of the gate a change needs: prints `ui`, `rust` or `all`.
#
#   scripts/change-scope.sh <base-ref>   # files changed since the merge base with <base-ref>,
#                                        # plus uncommitted and untracked files
#   scripts/change-scope.sh --stdin      # one path per line on stdin
#
# ui:   only demo/s3-browser/ui/**, docs/** and *.md. No clippy, no full lib run, no
#       tests/all: the lib tests in scripts/ui-scope-rust-tests.txt, `--bins`, fmt,
#       the UI checks and the e2e smoke still run.
# rust: only Rust sources and test inputs (src/, tests/, benches/, fuzz/, Cargo.*,
#       toolchain and lint configs), docs/** and *.md. No frontend lint; of vitest
#       only the tests that cite Rust code (gate.sh `server-facts`).
# all:  anything else, a mix of ui and rust, no change, or a base that does not resolve.
# Pushes to main, tags and manual runs never ask: CI runs everything there.
set -euo pipefail

classify() {
  local ui=0 rust=0 other=0 n=0 f
  while IFS= read -r f || [[ -n "$f" ]]; do
    [[ -z "$f" ]] && continue
    n=$((n + 1))
    case "$f" in
      demo/s3-browser/ui/*) ui=1 ;;
      src/* | tests/* | benches/* | fuzz/* | proptest-regressions/* | Cargo.toml | Cargo.lock | build.rs | clippy.toml | deny.toml | rust-toolchain.toml) rust=1 ;;
      docs/* | *.md) ;;
      *) other=1 ;;
    esac
  done
  if ((n == 0 || other == 1 || (ui == 1 && rust == 1))); then
    echo all
  elif ((rust == 1)); then
    echo rust
  else
    echo ui
  fi
}

if [[ "${1:-}" == --stdin ]]; then
  classify
  exit 0
fi

base="${1:?usage: change-scope.sh <base-ref> | --stdin}"
cd "$(git rev-parse --show-toplevel)"
if ! mb="$(git merge-base HEAD "$base" 2>/dev/null)"; then
  echo "change-scope: no merge base with $base: scope all" >&2
  echo all
  exit 0
fi
{
  git diff --name-only "$mb" HEAD
  git diff --name-only HEAD
  git ls-files --others --exclude-standard
} | sort -u | classify
