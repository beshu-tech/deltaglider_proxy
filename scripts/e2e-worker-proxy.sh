#!/usr/bin/env bash
# One proxy for one Playwright worker (demo/s3-browser/ui/e2e/fixtures.ts):
# starts it like e2e-smoke.sh does (scripts/lib/e2e-proxy.sh), prints
# `E2E_BASE_URL=<url>`, and stops it when this script gets SIGTERM.
#   scripts/e2e-worker-proxy.sh open|bootstrap
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
# shellcheck source=lib/e2e-proxy.sh
source "$ROOT/scripts/lib/e2e-proxy.sh"
e2e_start_proxy "${1:-open}" > /dev/null
trap 'exit 0' TERM INT
# The data dirs come first: the fixture takes the URL line as the end of the start-up.
echo "E2E_DATA_DIR=$E2E_DIR/data"
echo "E2E_TARGET_DIR=$E2E_DIR/qa-target"
echo "E2E_BASE_URL=$PLAYWRIGHT_BASE_URL"
wait "$E2E_PID"
