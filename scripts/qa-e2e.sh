#!/usr/bin/env bash
# Run the QA pass against a release binary: every e2e/qa-*.spec.ts
# (qa-regression, qa-a11y (axe), qa-jobs-*). Nightly CI runs this; it is not in the PR gate
# (it takes minutes and drives the whole admin UI).
#
# Each spec gets its OWN proxy with a fresh data dir, so the order of the
# specs does not matter (a job that one spec creates never shows up in
# another spec's "No jobs yet" step). The Playwright worker of a spec starts
# that proxy (e2e/fixtures.ts) and the spec reaches it through `proxy`.
# qa-health-next and qa-recovery run on a proxy that may add loopback S3 backends (mode qa-s3) and needs docker.
# qa-jobs-maintenance and the *-next specs run on two named
# backends (mode qa-jobs); the others run in bootstrap mode. A failed spec
# does not stop the others; the script fails when any spec failed.
#
#   DELTAGLIDER_PROXY_BIN=target/release/deltaglider_proxy ./scripts/qa-e2e.sh
#   QA_SPECS="qa-jobs-overview" ./scripts/qa-e2e.sh   # a subset
#   E2E_WORKERS=2 ./scripts/qa-e2e.sh                 # two specs at once, one proxy each
#
# qa-jobs-runs-next runs on the DEBUG binary (DELTAGLIDER_PROXY_DEBUG_BIN, default
# target/debug/deltaglider_proxy) when it exists: only a debug build has the stall that holds a
# copy job between its pages. Without it the spec copies 6000 objects instead.
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
UI="$ROOT/demo/s3-browser/ui"

mode_for() {
  case "$1" in
    qa-jobs-maintenance|qa-jobs-migrate-next|qa-jobs-reencrypt-next|qa-jobs-queued-r20) echo qa-jobs ;;
    qa-trace-open-next|qa-gate-signin-r44) echo open ;;
    qa-health-next|qa-recovery) echo qa-s3 ;;
    *) echo bootstrap ;;
  esac
}

specs=()
if [[ -n "${QA_SPECS:-}" ]]; then
  read -r -a specs <<< "$QA_SPECS"
else
  # Every e2e/qa-*.spec.ts, listed from the directory: a new spec runs
  # without an edit here (qa-regression and qa-a11y used to be hand-listed).
  for f in "$UI"/e2e/qa-*.spec.ts; do
    specs+=("$(basename "$f" .spec.ts)")
  done
fi

LOG_BASE="${E2E_LOG_OUT:-}"
workers="${E2E_WORKERS:-1}"
RELEASE_BIN="${DELTAGLIDER_PROXY_BIN:-$ROOT/target/release/deltaglider_proxy}"
# The test seams (`DGP_TEST_*`) exist in debug builds only (src/config/test_seams.rs).
DEBUG_BIN="${DELTAGLIDER_PROXY_DEBUG_BIN:-$ROOT/target/debug/deltaglider_proxy}"
OUT_DIR="$(mktemp -d)"
trap 'rm -rf "$OUT_DIR"' EXIT

# One spec in its own Playwright worker; the worker starts the proxy of the spec's mode (e2e/fixtures.ts).
run_spec() {
  local spec="$1"
  export E2E_PROXY_PER_WORKER=1 E2E_AUTH="$(mode_for "$spec")"
  export DELTAGLIDER_PROXY_BIN="$RELEASE_BIN"
  # A paged job that this spec stops must still run: the debug proxy waits 15 s after each page, so 501 objects (two pages) are enough.
  if [[ "$spec" == qa-jobs-runs-next && -f "$DEBUG_BIN" ]]; then
    export DELTAGLIDER_PROXY_BIN="$DEBUG_BIN" DGP_TEST_MAINTENANCE_OBJECT_STALL_MS=15000
  fi
  [[ -f "$DELTAGLIDER_PROXY_BIN" ]] || { echo "error: binary not found: $DELTAGLIDER_PROXY_BIN (set DELTAGLIDER_PROXY_BIN or build --release)" >&2; exit 1; }
  # A proxy of the caller's shell must not reach the spec: the worker proxy is the only one.
  unset PLAYWRIGHT_BASE_URL
  if [[ -n "$LOG_BASE" ]]; then export E2E_LOG_OUT="${LOG_BASE%.log}-$spec.log"; fi
  export QA_ACCESS_KEY="${E2E_ACCESS_KEY:-qa-admin-key}" QA_SECRET_KEY="${E2E_SECRET_KEY:-qa-admin-secret-0123456789}" QA_PUBLIC_BUCKET=qa-public
  export QA_REGRESSION=1
  # One report and one results dir per spec, so a later spec does not
  # overwrite the evidence of an earlier failure.
  export PLAYWRIGHT_HTML_OUTPUT_DIR="$UI/playwright-report/$spec"
  cd "$UI"
  npx playwright test "e2e/$spec.spec.ts" --workers 1 --output "test-results/$spec"
}

failed=()
# Wait for one running spec to end, print its output and record a failure.
reap_one() {
  local pid spec
  wait -n || true
  for pid in "${!running[@]}"; do
    if ! kill -0 "$pid" 2>/dev/null; then
      spec="${running[$pid]}"
      unset "running[$pid]"
      if wait "$pid"; then echo "=== $spec: passed"; else echo "=== $spec: FAILED"; failed+=("$spec"); fi
      [[ "$workers" -gt 1 ]] && cat "$OUT_DIR/$spec.out"
      return
    fi
  done
}
# Two specs at once need bash 4.3 (`declare -A`, `wait -n`); one at a time runs on the bash 3.2 of macOS.
if [[ "$workers" -gt 1 ]]; then declare -A running=(); fi
for spec in "${specs[@]}"; do
  echo "=== $spec ($(mode_for "$spec") proxy)"
  if [[ "$workers" -le 1 ]]; then
    # A subshell per spec: its env does not reach the next one.
    if ( run_spec "$spec" ); then echo "=== $spec: passed"; else echo "=== $spec: FAILED"; failed+=("$spec"); fi
    continue
  fi
  while [[ ${#running[@]} -ge "$workers" ]]; do reap_one; done
  ( run_spec "$spec" ) > "$OUT_DIR/$spec.out" 2>&1 &
  running[$!]="$spec"
done
if [[ "$workers" -gt 1 ]]; then
  while [[ ${#running[@]} -gt 0 ]]; do reap_one; done
fi

if [[ ${#failed[@]} -gt 0 ]]; then
  echo "QA e2e: ${#failed[@]} of ${#specs[@]} specs failed: ${failed[*]}" >&2
  exit 1
fi
echo "QA e2e: all ${#specs[@]} specs passed"
