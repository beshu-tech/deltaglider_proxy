# shellcheck shell=bash
# Shared by scripts/e2e-smoke.sh and scripts/qa-e2e.sh: start one
# DeltaGlider proxy (filesystem backend, free port) for a Playwright run.
#
#   source scripts/lib/e2e-proxy.sh
#   e2e_start_proxy open|bootstrap|qa-jobs|qa-s3|docs   # exports PLAYWRIGHT_BASE_URL, sets an EXIT trap
#
# bootstrap mode: SigV4 bootstrap creds in `access:` (E2E_ACCESS_KEY /
# E2E_SECRET_KEY) and the `qa-public` bucket with `public_prefixes: ["pub/"]`,
# the shape `demo/s3-browser/ui/e2e/qa-regression.spec.ts` expects.
# qa-jobs mode: the same as bootstrap, but with TWO named filesystem backends,
# `local-disk` (the default, data in $E2E_DIR/data) and `qa-target`, so a
# migrate has somewhere to go (e2e/qa-jobs-maintenance.spec.ts).
# qa-s3 mode: the same as bootstrap, with the connection probe on, and loopback S3 backends are allowed: a spec adds a MinIO
# of its own and stops it (e2e/qa-health-next.spec.ts).
# docs mode (scripts/docs-screenshots.sh): bootstrap creds and ONE backend,
# `local-disk`; the screenshot seed adds the rest of the fixed cast through
# the admin API. Its state dir is fixed (E2E_STATE_DIR, default
# /tmp/dgp-docs) because the backend path shows in the screenshots, and it
# allows loopback backends because the S3 backends are a local MinIO.
# All modes use the admin password `testpass` (tests/common/mod.rs).

E2E_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
E2E_BIN="${DELTAGLIDER_PROXY_BIN:-$E2E_ROOT/target/release/deltaglider_proxy}"
export E2E_ACCESS_KEY="${E2E_ACCESS_KEY:-qa-admin-key}"
export E2E_SECRET_KEY="${E2E_SECRET_KEY:-qa-admin-secret-0123456789}"

e2e_cleanup() {
  if [[ -n "${E2E_PID:-}" ]]; then
    kill "$E2E_PID" 2>/dev/null || true
    wait "$E2E_PID" 2>/dev/null || true
  fi
  if [[ -n "${E2E_DIR:-}" ]]; then
    # Keep the proxy log for a failed run (CI uploads it).
    if [[ -n "${E2E_LOG_OUT:-}" && -f "$E2E_DIR/proxy.log" ]]; then
      cp "$E2E_DIR/proxy.log" "$E2E_LOG_OUT" || true
    fi
    rm -rf "$E2E_DIR"
  fi
}

e2e_start_proxy() {
  local mode="$1"
  if [[ ! -f "$E2E_BIN" ]]; then
    echo "error: binary not found: $E2E_BIN (set DELTAGLIDER_PROXY_BIN or build --release)" >&2
    exit 1
  fi
  # Avoid fixed ports: a stale local proxy or parallel run must not mask a failed start.
  local port="${E2E_PORT:-}"
  if [[ -z "$port" ]]; then
    port="$(python3 -c 'import socket; s=socket.socket(); s.bind(("127.0.0.1",0)); print(s.getsockname()[1]); s.close()')"
  fi

  if [[ "$mode" == docs ]]; then
    E2E_DIR="${E2E_STATE_DIR:-/tmp/dgp-docs}"
    rm -rf "$E2E_DIR"
    mkdir -p "$E2E_DIR"
  else
    E2E_DIR="$(mktemp -d)"
  fi
  mkdir -p "$E2E_DIR/data"
  : > "$E2E_DIR/data/.dg-root"
  local config="$E2E_DIR/e2e.yaml"
  case "$mode" in
    open)
      cat > "$config" <<YAML
access:
  authentication: "none"
storage:
  filesystem: "$E2E_DIR/data"
advanced:
  listen_addr: "127.0.0.1:$port"
YAML
      ;;
    bootstrap|qa-s3)
      cat > "$config" <<YAML
access:
  access_key_id: "$E2E_ACCESS_KEY"
  secret_access_key: "$E2E_SECRET_KEY"
storage:
  filesystem: "$E2E_DIR/data"
  buckets:
    qa-public:
      public_prefixes: ["pub/"]
advanced:
  listen_addr: "127.0.0.1:$port"
YAML
      ;;
    qa-jobs)
      mkdir -p "$E2E_DIR/qa-target"
      : > "$E2E_DIR/qa-target/.dg-root"
      cat > "$config" <<YAML
access:
  access_key_id: "$E2E_ACCESS_KEY"
  secret_access_key: "$E2E_SECRET_KEY"
storage:
  backends:
    - name: local-disk
      type: filesystem
      path: "$E2E_DIR/data"
    - name: qa-target
      type: filesystem
      path: "$E2E_DIR/qa-target"
  default_backend: local-disk
  buckets:
    qa-public:
      public_prefixes: ["pub/"]
advanced:
  listen_addr: "127.0.0.1:$port"
YAML
      ;;
    docs)
      mkdir -p "$E2E_DIR/local-disk"
      : > "$E2E_DIR/local-disk/.dg-root"
      cat > "$config" <<YAML
access:
  access_key_id: "$E2E_ACCESS_KEY"
  secret_access_key: "$E2E_SECRET_KEY"
storage:
  backends:
    - name: local-disk
      type: filesystem
      path: "$E2E_DIR/local-disk"
  default_backend: local-disk
advanced:
  listen_addr: "127.0.0.1:$port"
YAML
      ;;
    *)
      echo "error: unknown e2e auth mode '$mode' (open|bootstrap|qa-jobs|qa-s3|docs)" >&2
      exit 2
      ;;
  esac
  trap e2e_cleanup EXIT

  # cwd = the temp dir: the proxy writes state files next to its cwd.
  (
    cd "$E2E_DIR"
    if [[ "$mode" == docs ]]; then
      export DGP_BACKEND_ALLOW_LOCAL=true
      # The HA shots set a config sync bucket, which the proxy accepts only
      # with a shared config DB key (a fixed test value, at least 32 chars).
      export DGP_CONFIG_DB_KEY=docs-screenshots-config-db-key-0123456789
    else
      # Not for docs: RUST_LOG locks the Log level card of the System page.
      export RUST_LOG="${E2E_RUST_LOG:-deltaglider_proxy=info}"
      # qa-s3 keeps the connection probe on (Add Backend refuses a bad backend; the loop marks a stopped one within 3 s).
      if [[ "$mode" == qa-s3 ]]; then export DGP_BACKEND_ALLOW_LOCAL=true DGP_BACKEND_HEALTH_INTERVAL_SECS=3; boot_probe=enforce; fi
    fi
    # Deterministic admin password `testpass` (same hash as tests/common/mod.rs).
    DGP_CONFIG="$config" \
      DGP_BOOTSTRAP_PASSWORD_HASH='$2b$04$s7/yy6Z363jZoQodArpuDeP00U.zE1QPi0bxM/o9BOZDs6tDbss5q' \
      DGP_BOOT_BACKEND_PROBE="${boot_probe:-off}" \
      exec "$E2E_BIN" > "$E2E_DIR/proxy.log" 2>&1
  ) &
  E2E_PID=$!

  local ready=0
  for _ in $(seq 1 150); do
    if ! kill -0 "$E2E_PID" 2>/dev/null; then
      wait "$E2E_PID" || true
      echo "error: proxy exited before healthy (port $port); log:" >&2
      tail -40 "$E2E_DIR/proxy.log" >&2 || true
      exit 1
    fi
    if curl -sf "http://127.0.0.1:${port}/_/health" >/dev/null 2>&1; then
      ready=1
      break
    fi
    sleep 0.2
  done
  if [[ "$ready" -ne 1 ]]; then
    echo "error: proxy did not become healthy on port $port; log:" >&2
    tail -40 "$E2E_DIR/proxy.log" >&2 || true
    exit 1
  fi
  export PLAYWRIGHT_BASE_URL="http://127.0.0.1:${port}"
  export E2E_AUTH="$mode"
}
