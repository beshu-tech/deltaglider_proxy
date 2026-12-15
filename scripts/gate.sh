#!/usr/bin/env bash
# The CI merge gate (.github/workflows/ci.yml) on this machine: the same steps,
# the same check scripts (scripts/ci-checks.sh) and the same scope rule
# (scripts/change-scope.sh).
#
#   scripts/gate.sh                  # scope from the diff against origin/main
#   GATE_SCOPE=all scripts/gate.sh   # everything, as a push to main runs it
#
# Env: GATE_SCOPE (ui|rust|all), GATE_BASE (default origin/main), GATE_LOG_DIR
# (default: a new temp dir), GATE_FAIL_FAST=1 (stop at the first red step),
# DELTAGLIDER_PROXY_BIN (default: a debug build made here; CI uses release),
# E2E_WORKERS (default 3, as CI).
# The S3 tests need MinIO: MINIO_ENDPOINT=... DGP_TEST_REQUIRE_MINIO=1 (else they skip).
# The bootstrap smoke runs the client snippets when SNIPPET_PYTHON is set
# (CI sets CLIENT_SNIPPETS_REQUIRED=1). Prints `<step> exit <code> (<s>s)` per
# step and the total time; exits 1 when a step failed.
set -uo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
UI="$ROOT/demo/s3-browser/ui"
cd "$ROOT"
# CI sets it (ci.yml env); locally the incremental dir (2.3 GB) got cargo test OOM-killed.
export CARGO_INCREMENTAL=0
# vitest workers: at most 4 on a shared host unless the caller says otherwise.
export VITEST_MAX_WORKERS="${VITEST_MAX_WORKERS:-4}"
# Playwright workers of the smoke, as in ci.yml `e2e-smoke`; each starts its own proxy.
export E2E_WORKERS="${E2E_WORKERS:-3}"

LOG="${GATE_LOG_DIR:-$(mktemp -d -t gate.XXXXXX)}"
mkdir -p "$LOG"
SCOPE="${GATE_SCOPE:-$(scripts/change-scope.sh "${GATE_BASE:-origin/main}")}"
case "$SCOPE" in ui | rust | all) ;; *) echo "error: GATE_SCOPE=$SCOPE: use ui, rust or all" >&2; exit 2 ;; esac
echo "gate: scope $SCOPE at $(git rev-parse --short HEAD), logs in $LOG"

start=$SECONDS
failed=()
run() {
  local name=$1 rc=0 s=$SECONDS
  shift
  "$@" > "$LOG/$name.log" 2>&1 || rc=$?
  echo "$name exit $rc ($((SECONDS - s))s)"
  if ((rc != 0)); then
    failed+=("$name")
    tail -20 "$LOG/$name.log" | sed 's/^/    /'
    if [[ "${GATE_FAIL_FAST:-}" == 1 ]]; then finish; fi
  fi
}
finish() {
  echo "gate: total $((SECONDS - start))s, scope $SCOPE"
  if ((${#failed[@]} > 0)); then
    echo "gate: FAILED: ${failed[*]}"
    exit 1
  fi
  echo "gate: all green"
  exit 0
}
ui() { (cd "$UI" && "$@"); }
ui_server_facts() {
  # shellcheck disable=SC2046
  (cd "$UI" && npx vitest run $(grep -rl "test/serverFacts'" src/__tests__))
}
ui_scope_lib_tests() {
  # shellcheck disable=SC2046
  cargo test --locked --lib -- $(grep -vE '^\s*(#|$)' scripts/ui-scope-rust-tests.txt)
}

# 1. Every shell check (ci.yml `checks`) and rustfmt.
run checks scripts/ci-checks.sh
run fmt cargo fmt --all -- --check

# 2. Frontend (ci.yml `frontend-lint`): not for a Rust-only change.
[[ -d "$UI/node_modules" ]] || run npm-ci ui npm ci
if [[ "$SCOPE" != rust ]]; then
  run lint ui npm run lint:strict
  run typecheck ui npm run typecheck
  run knip ui npm run knip
  run vitest ui npm run test:all
else
  # The UI tests that cite Rust code by file and token (src/test/serverFacts.ts).
  run server-facts ui_server_facts
fi

# 3. The embedded UI (ci.yml `build-ui`): every scope, the binary embeds it.
run ui-build ui env PROD=true npm run build
run fingerprints scripts/check-bundle-fingerprints.sh demo/s3-browser/ui/dist Cargo.toml

# 4. Rust (ci.yml `clippy`, `test-unit`, `test-integration`, `test-delta`).
if [[ "$SCOPE" == ui ]]; then
  run rust-ui-scope-lib ui_scope_lib_tests
  run rust-bins cargo test --locked --bins
else
  run clippy cargo clippy --locked --all-targets --all-features -- -D warnings
  run rustdoc env RUSTDOCFLAGS="-D warnings" cargo doc --locked --no-deps
  run rust-lib-bins cargo test --locked --lib --bins
  run rust-integration cargo test --locked --test all
fi

# 5. The binary: docs examples, config schema, e2e smoke (ci.yml `docs`, `config-schema`, `e2e-smoke`).
BIN="${DELTAGLIDER_PROXY_BIN:-}"
if [[ -z "$BIN" ]]; then
  run binary cargo build --locked --bin deltaglider_proxy
  BIN="${CARGO_TARGET_DIR:-$ROOT/target}/debug/deltaglider_proxy"
fi
export DELTAGLIDER_PROXY_BIN="$BIN"
run docs-yaml scripts/check-docs-yaml-examples.sh
config_schema() { "$BIN" config schema --out "$LOG/deltaglider.schema.json" && "$BIN" config lint deltaglider_proxy.example.yaml; }
run config-schema config_schema
run smoke-open env E2E_AUTH=open E2E_LOG_OUT="$LOG/proxy-open.log" scripts/e2e-smoke.sh
run smoke-bootstrap env E2E_AUTH=bootstrap E2E_LOG_OUT="$LOG/proxy-bootstrap.log" scripts/e2e-smoke.sh

finish
