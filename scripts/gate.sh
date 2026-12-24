#!/usr/bin/env bash
# The local gate. Two modes:
#   scripts/gate.sh [--fast] [--filter <expr>] [--integration <expr>] [--ui-filter <expr>]
#       Between fix rounds. Runs only what the changed files need: a docs or script
#       change runs the shell checks; Rust adds fmt + `cargo test --lib`; the UI adds
#       lint + tsc + vitest. No clippy, no rustdoc, no full `--test all`.
#   scripts/gate.sh --full [--with-ui] [--with-qa] [--skip-minio]
#       ONCE before a push: the CI merge gate (.github/workflows/ci.yml) on this
#       machine: same steps, same scripts/ci-checks.sh, same scope rule (scripts/change-scope.sh).
#   --dry-run   print the plan (`PLAN <step>: <command>`, `SKIP <step>: <why>`), run nothing.
#   --base <ref>  diff base (default origin/main); changed = merge base..HEAD + uncommitted + untracked.
#
# Env: GATE_BASE, GATE_SCOPE (full only: ui|rust|all), GATE_LOG_DIR (default: a new temp dir),
# GATE_FAIL_FAST=1 (stop at the first red step), GATE_CHANGED_FILES_OVERRIDE (a file list,
# for tests), GATE_MEMINFO / GATE_MIN_AVAIL_GIB (memory warning, default 8), DELTAGLIDER_PROXY_BIN
# (default: a debug build made here; CI uses release), E2E_WORKERS (default 3, as CI).
# The S3 tests need MinIO: MINIO_ENDPOINT=... (then DGP_TEST_REQUIRE_MINIO=1 as in CI); without it
# they skip and --full warns, unless --skip-minio. The bootstrap smoke runs the client snippets when
# SNIPPET_PYTHON is set (CI sets CLIENT_SNIPPETS_REQUIRED=1).
# Prints `<step> exit <code> (<s>s)` per step and the total time; exits 1 when a step failed.
set -uo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
UI="$ROOT/demo/s3-browser/ui"
cd "$ROOT"

MODE="" DRY=0 WITH_UI=0 WITH_QA=0 SKIP_MINIO=0 FILTER="" INTEGRATION="" UI_FILTER=""
BASE="${GATE_BASE:-origin/main}"
need_value() { [[ $# -ge 2 && -n "$2" ]] || { echo "error: $1 needs a value" >&2; exit 2; }; }
while (($# > 0)); do
  case "$1" in
    --fast) MODE=fast ;;
    --full) MODE=full ;;
    --dry-run) DRY=1 ;;
    --with-ui) WITH_UI=1 ;;
    --with-qa) WITH_QA=1 ;;
    --skip-minio) SKIP_MINIO=1 ;;
    --base) need_value "$@"; BASE="$2"; shift ;;
    --filter) need_value "$@"; FILTER="$2"; shift ;;
    --integration) need_value "$@"; INTEGRATION="$2"; shift ;;
    --ui-filter) need_value "$@"; UI_FILTER="$2"; shift ;;
    -h | --help) sed -n '2,/^set -uo/p' "$0" | sed '$d;s/^# \{0,1\}//'; exit 0 ;;
    *) echo "error: unknown argument $1 (see --help)" >&2; exit 2 ;;
  esac
  shift
done
if [[ -z "$MODE" ]]; then
  if [[ -n "${GATE_SCOPE:-}" ]]; then MODE=full; else MODE=fast; fi
fi
if [[ "$MODE" == fast ]] && ((WITH_UI || WITH_QA || SKIP_MINIO)); then
  echo "error: --with-ui, --with-qa and --skip-minio belong to --full" >&2; exit 2
fi
if [[ "$MODE" == full && -n "$FILTER$INTEGRATION$UI_FILTER" ]]; then
  echo "error: --filter, --integration and --ui-filter belong to --fast; --full runs everything" >&2; exit 2
fi

# CI sets it (ci.yml env); locally the incremental dir (2.3 GB) got cargo test OOM-killed.
export CARGO_INCREMENTAL=0
# vitest workers: at most 4 on a shared host unless the caller says otherwise.
export VITEST_MAX_WORKERS="${VITEST_MAX_WORKERS:-4}"
# Playwright workers of the smoke, as in ci.yml `e2e-smoke`; each starts its own proxy.
export E2E_WORKERS="${E2E_WORKERS:-3}"

# ── Changed files ─────────────────────────────────────────────────────────
BASE_OK=1
changed_files() {
  if [[ -n "${GATE_CHANGED_FILES_OVERRIDE+x}" ]]; then
    printf '%s\n' "$GATE_CHANGED_FILES_OVERRIDE" | tr -s ' \t' '\n\n' | sed '/^$/d'
    return
  fi
  local mb
  if mb="$(git merge-base HEAD "$BASE" 2>/dev/null)"; then
    git diff --name-only "$mb" HEAD
  else
    BASE_OK=0
  fi
  git diff --name-only HEAD
  git ls-files --others --exclude-standard
}
FILES="$(changed_files | sort -u)"
if ((BASE_OK == 0)); then
  echo "gate: warning: no merge base with $BASE: assuming Rust and UI changed" >&2
fi

RUST=0 UI_CH=0
while IFS= read -r f; do
  case "$f" in
    demo/s3-browser/ui/*) UI_CH=1 ;;
    src/* | tests/* | benches/* | proptest-regressions/* | Cargo.toml | Cargo.lock | build.rs | clippy.toml | rust-toolchain.toml) RUST=1 ;;
  esac
done <<< "$FILES"
((BASE_OK == 0)) && RUST=1 UI_CH=1
[[ -n "$FILTER$INTEGRATION" ]] && RUST=1
[[ -n "$UI_FILTER" ]] && UI_CH=1

SCOPE=""
if [[ "$MODE" == full ]]; then
  if [[ -n "${GATE_SCOPE:-}" ]]; then
    SCOPE="$GATE_SCOPE"
  elif ((BASE_OK == 0)); then
    SCOPE=all
  else
    SCOPE="$(printf '%s\n' "$FILES" | scripts/change-scope.sh --stdin)"
  fi
  case "$SCOPE" in ui | rust | all) ;; *) echo "error: GATE_SCOPE=$SCOPE: use ui, rust or all" >&2; exit 2 ;; esac
  [[ "$SCOPE" == rust ]] && ((WITH_UI)) && SCOPE=all
fi

# ── Host checks (--full) ──────────────────────────────────────────────────
memory_check() {
  local min="${GATE_MIN_AVAIL_GIB:-8}" kb gib
  kb="$(awk '/^MemAvailable:/ {print $2}' "${GATE_MEMINFO:-/proc/meminfo}" 2>/dev/null)"
  if [[ -z "$kb" ]]; then echo "gate: memory unknown (no MemAvailable)"; return; fi
  gib=$((kb / 1024 / 1024))
  if ((gib < min)); then
    echo "gate: WARNING: ${gib} GiB memory available, a full Rust build wants ${min}+; check \`free -g\` and other jobs first"
  else
    echo "gate: memory ${gib} GiB available"
  fi
}
minio_check() {
  if [[ -n "${MINIO_ENDPOINT:-}" ]]; then
    export DGP_TEST_REQUIRE_MINIO="${DGP_TEST_REQUIRE_MINIO:-1}"
    echo "gate: MinIO at $MINIO_ENDPOINT, DGP_TEST_REQUIRE_MINIO=$DGP_TEST_REQUIRE_MINIO"
  elif ((SKIP_MINIO)); then
    echo "gate: --skip-minio: the S3 integration tests skip; CI does not skip them"
  else
    echo "gate: WARNING: MINIO_ENDPOINT is not set: the S3 integration tests skip, so this run is NOT the CI gate." \
      "Start MinIO and set MINIO_ENDPOINT=http://localhost:9000, or pass --skip-minio"
  fi
}

LOG="<log-dir>"
if ((DRY)); then
  echo "gate: DRY RUN, mode $MODE, base $BASE${SCOPE:+, scope $SCOPE}, rust=$RUST ui=$UI_CH, $(printf '%s' "$FILES" | grep -c .) changed file(s)"
else
  LOG="${GATE_LOG_DIR:-$(mktemp -d -t gate.XXXXXX)}"
  mkdir -p "$LOG"
  echo "gate: mode $MODE${SCOPE:+, scope $SCOPE} at $(git rev-parse --short HEAD), rust=$RUST ui=$UI_CH, logs in $LOG"
fi
if [[ "$MODE" == full ]]; then
  memory_check
  minio_check
fi

# ── Steps ─────────────────────────────────────────────────────────────────
start=$SECONDS
failed=()
run() {
  local name=$1 rc=0 s=$SECONDS
  shift
  if ((DRY)); then echo "PLAN $name: $*"; return; fi
  "$@" > "$LOG/$name.log" 2>&1 || rc=$?
  echo "$name exit $rc ($((SECONDS - s))s)"
  if ((rc != 0)); then
    failed+=("$name")
    tail -20 "$LOG/$name.log" | sed 's/^/    /'
    if [[ "${GATE_FAIL_FAST:-}" == 1 ]]; then finish; fi
  fi
}
skip() { echo "SKIP $1: $2"; }
finish() {
  if ((DRY)); then echo "gate: dry run, nothing executed"; exit 0; fi
  echo "gate: total $((SECONDS - start))s, mode $MODE"
  if ((${#failed[@]} > 0)); then
    echo "gate: FAILED: ${failed[*]}"
    exit 1
  fi
  echo "gate: all green"
  exit 0
}
ui() { (cd "$UI" && "$@"); }
# vitest can print `Errors N` (unhandled errors) and still look green in a summary: fail on it, as CI does.
ui_vitest() {
  local out rc
  out="$(mktemp)"
  (cd "$UI" && "$@") 2>&1 | tee "$out"
  rc=${PIPESTATUS[0]}
  if grep -Eq '^[[:space:]]*Errors[[:space:]]+[0-9]+' "$out"; then
    echo "gate: vitest reported Errors" >&2
    rc=1
  fi
  rm -f "$out"
  return "$rc"
}
ui_vitest_server_facts() {
  # shellcheck disable=SC2046
  ui_vitest npx vitest run $(cd "$UI" && grep -rl "test/serverFacts'" src/__tests__)
}
cargo_test_ui_scope_lib() {
  # shellcheck disable=SC2046
  cargo test --locked --lib -- $(grep -vE '^\s*(#|$)' scripts/ui-scope-rust-tests.txt)
}
ensure_node_modules() { [[ -d "$UI/node_modules" ]] || run npm-ci ui npm ci; }

# ── --fast ────────────────────────────────────────────────────────────────
if [[ "$MODE" == fast ]]; then
  run checks scripts/ci-checks.sh
  if ((RUST)); then
    run fmt cargo fmt --all -- --check
    if [[ -n "$FILTER" ]]; then
      run rust-lib cargo test --lib --locked "$FILTER"
    elif [[ -z "$INTEGRATION" ]]; then
      run rust-lib cargo test --lib --locked
    fi
    [[ -n "$INTEGRATION" ]] && run rust-integration cargo test --locked --test all -- "$INTEGRATION"
    skip rust-slow "left to --full"
  else
    skip rust "no Rust file changed"
  fi
  if ((UI_CH)); then
    ensure_node_modules
    run ui-lint ui npm run lint:strict
    run ui-typecheck ui npm run typecheck
    if [[ -n "$UI_FILTER" ]]; then
      run ui-vitest ui_vitest npx vitest run "$UI_FILTER"
    else
      run ui-vitest ui_vitest npm run test:changed
    fi
  else
    skip ui "no UI file changed"
  fi
  finish
fi

# ── --full: the CI merge gate ─────────────────────────────────────────────
# 1. Every shell check (ci.yml `checks`) and rustfmt.
run checks scripts/ci-checks.sh
run fmt cargo fmt --all -- --check

# 2. Frontend (ci.yml `frontend-lint`): not for a Rust-only change.
ensure_node_modules
if [[ "$SCOPE" != rust ]]; then
  run lint ui npm run lint:strict
  run typecheck ui npm run typecheck
  run knip ui npm run knip
  run vitest ui_vitest npm run test:all
else
  # The UI tests that cite Rust code by file and token (src/test/serverFacts.ts).
  run server-facts ui_vitest_server_facts
fi

# 3. The embedded UI (ci.yml `build-ui`): every scope, the binary embeds it.
run ui-build ui env PROD=true npm run build
run fingerprints scripts/check-bundle-fingerprints.sh demo/s3-browser/ui/dist Cargo.toml

# 4. Rust (ci.yml `clippy`, `test-unit`, `test-integration`, `test-delta`).
if [[ "$SCOPE" == ui ]]; then
  run rust-ui-scope-lib cargo_test_ui_scope_lib
  run rust-bins cargo test --locked --bins
else
  run clippy cargo clippy --locked --all-targets --all-features -- -D warnings
  run rustdoc env RUSTDOCFLAGS="-D warnings" cargo doc --locked --no-deps
  run rust-lib-bins cargo test --locked --lib --bins
  run rust-integration cargo test --locked --test all
  run memory-bound cargo test --locked --features test-support --test memory_bound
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

# 6. The nightly Playwright QA pass: pass --with-qa after an admin API, config or IAM change.
if ((WITH_QA)); then
  run qa-e2e scripts/qa-e2e.sh
fi

finish
