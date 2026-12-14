#!/usr/bin/env bash
# Start a minimal DeltaGlider instance (filesystem backend) and run the
# Playwright `e2e/` suite (smoke + full flow) against the embedded `/_/` UI.
#
#   E2E_AUTH=open      (default) authentication: none
#   E2E_AUTH=bootstrap bootstrap SigV4 creds + admin password; the full-flow
#                      spec for that mode logs in instead of auto-connecting.
#   E2E_WORKERS=N      Playwright workers (default 1). Above 1, each worker
#                      starts its own proxy (e2e/fixtures.ts): tests change
#                      global proxy state, so workers never share one.
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
# shellcheck source=lib/e2e-proxy.sh
source "$ROOT/scripts/lib/e2e-proxy.sh"
workers="${E2E_WORKERS:-1}"
if [[ "$workers" == 1 ]]; then
  e2e_start_proxy "${E2E_AUTH:-open}"
else
  export E2E_PROXY_PER_WORKER=1 E2E_AUTH="${E2E_AUTH:-open}"
  [[ -f "$E2E_BIN" ]] || { echo "error: binary not found: $E2E_BIN" >&2; exit 1; }
  export DELTAGLIDER_PROXY_BIN="$E2E_BIN"
fi

cd "$ROOT/demo/s3-browser/ui"
# Not `exec`: that would drop the EXIT trap and leave the proxy running.
npx playwright test e2e/ --workers "$workers"
