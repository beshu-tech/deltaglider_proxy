#!/usr/bin/env bash
# Plans of scripts/gate.sh (--dry-run, GATE_CHANGED_FILES_OVERRIDE): which steps each mode and
# change set runs and skips. Hermetic: no cargo, no npm, no git state.
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
T="$(mktemp -d)"; trap 'rm -rf "$T"' EXIT
fail=0
# plan <name> <changed files> <gate args...>: the output goes to $T/<name>.
plan() {
    local name="$1" files="$2"
    shift 2
    env -u MINIO_ENDPOINT -u DGP_TEST_REQUIRE_MINIO GATE_SCOPE="${GATE_SCOPE:-}" GATE_MEMINFO="${GATE_MEMINFO:-/dev/null}" \
        GATE_CHANGED_FILES_OVERRIDE="$files" "$ROOT/scripts/gate.sh" "$@" --dry-run > "$T/$name" 2>&1 || {
        echo "FAIL $name: gate.sh exited non-zero" >&2; cat "$T/$name" >&2; fail=1; }
}
has()  { grep -E "^PLAN .*$2" "$T/$1" > /dev/null || { echo "FAIL $1: no step matches '$2'" >&2; fail=1; }; }
lacks() { if grep -E "^PLAN .*$2" "$T/$1" > /dev/null; then echo "FAIL $1: unexpected step '$2'" >&2; fail=1; fi; }
says() { grep -E -- "$2" "$T/$1" > /dev/null || { echo "FAIL $1: output lacks '$2'" >&2; fail=1; }; }
before=0
done_() { if ((fail == before)); then echo "ok $1"; else echo "FAILED $1" >&2; fi; before=$fail; }

plan docs "docs/product/a.md CHANGELOG.md" --fast
has docs 'scripts/ci-checks.sh'; lacks docs 'cargo'; lacks docs 'npm'; lacks docs 'vitest'; done_ docs-only

plan scripts "scripts/gate.sh scripts/check-spdx-headers.sh .github/workflows/ci.yml" --fast
has scripts 'scripts/ci-checks.sh'; lacks scripts 'cargo'; lacks scripts 'npm'; done_ script-only

plan nochange "" --fast
has nochange 'scripts/ci-checks.sh'; lacks nochange 'cargo'; done_ no-change

plan rust "src/storage/mod.rs" --fast --filter foo
has rust 'scripts/ci-checks.sh'; has rust 'cargo fmt --all -- --check'
has rust 'cargo test --lib --locked foo$'
lacks rust 'clippy'; lacks rust 'cargo doc'; lacks rust '--test all'; lacks rust 'npm'; done_ rust-fast-filter

plan rustdefault "Cargo.lock"
has rustdefault 'cargo test --lib --locked$'; lacks rustdefault 'clippy'; done_ rust-fast-default-mode

plan rustit "tests/iam_test.rs" --integration iam_test::
has rustit 'DGP_REPLAY_WINDOW_SECS=0 DGP_BACKEND_ALLOW_LOCAL=true cargo test --locked --test all -- iam_test::$'
lacks rustit 'clippy'; lacks rustit 'cargo test --lib'; done_ rust-fast-integration

plan ui "demo/s3-browser/ui/src/App.tsx" --fast
has ui 'npm run lint:strict'; has ui 'npm run typecheck'; has ui 'npm run test:changed'
lacks ui 'cargo'; done_ ui-fast

plan uif "demo/s3-browser/ui/src/App.tsx" --fast --ui-filter Foo
has uif 'npx vitest run Foo$'; lacks uif 'cargo'; done_ ui-fast-filter

plan mixed "src/a.rs demo/s3-browser/ui/src/a.ts"
has mixed 'cargo fmt'; has mixed 'npm run typecheck'; done_ mixed-fast

plan full "src/a.rs demo/s3-browser/ui/src/a.ts" --full
for s in 'scripts/ci-checks.sh' 'cargo fmt --all -- --check' 'cargo clippy --locked --all-targets --all-features -- -D warnings' \
    'RUSTDOCFLAGS=-D warnings cargo doc --locked --no-deps' 'cargo test --locked --lib --bins' \
    'DGP_REPLAY_WINDOW_SECS=0 DGP_BACKEND_ALLOW_LOCAL=true cargo test --locked --test all' \
    'npm run lint:strict' 'npm run knip' 'npm run test:all' 'scripts/e2e-smoke.sh'; do has full "$s"; done
lacks full 'qa-e2e'; says full 'WARNING: MINIO_ENDPOINT is not set'; done_ full

plan fulldocs "docs/a.md" --full
has fulldocs 'rust-ui-scope-lib'; lacks fulldocs 'clippy'; lacks fulldocs '--test all'; done_ full-docs-scope-ui
GATE_SCOPE=all plan fullall "docs/a.md" --full
has fullall 'clippy'; done_ full-scope-override

plan fullrust "src/a.rs" --full --with-ui --with-qa --skip-minio
has fullrust 'npm run lint:strict'; has fullrust 'scripts/qa-e2e.sh'
says fullrust '--skip-minio'; done_ full-with-ui-qa

T_MINIO="$(MINIO_ENDPOINT=http://localhost:9000 GATE_CHANGED_FILES_OVERRIDE="src/a.rs" GATE_MEMINFO=/dev/null "$ROOT/scripts/gate.sh" --full --dry-run 2>&1)"
grep -q 'DGP_TEST_REQUIRE_MINIO=1' <<< "$T_MINIO" || { echo "FAIL minio: DGP_TEST_REQUIRE_MINIO not set" >&2; fail=1; }
done_ minio-required

printf 'MemAvailable: %s kB\n' $((2 * 1024 * 1024)) > "$T/meminfo"
GATE_MEMINFO="$T/meminfo" plan lowmem "src/a.rs" --full
says lowmem 'WARNING: 2 GiB memory available'; done_ low-memory-warning

# Bad arguments exit 2 and run nothing.
for args in "--full --filter x" "--fast --with-qa" "--bogus"; do
    # shellcheck disable=SC2086
    rc=0; "$ROOT/scripts/gate.sh" $args --dry-run > /dev/null 2>&1 || rc=$?
    [[ "$rc" == 2 ]] || { echo "FAIL args '$args': exit $rc, want 2" >&2; fail=1; }
done
done_ bad-arguments
exit $fail
