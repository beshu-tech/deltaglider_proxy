#!/usr/bin/env bash
# Every shell check of the CI gate, in one place: CI (ci.yml `checks`) and
# scripts/gate.sh both run this file, so a check cannot run in only one of them.
# Prints `<check> exit <code>` for each; exits 1 when any failed.
# check-workflows.sh reads SKIP_CHECK_BEFORE/_AFTER/_MESSAGE when set (CI sets them).
set -uo pipefail

cd "$(dirname "$0")/.."

failed=()
check() {
  local name=$1 rc=0
  shift
  "$@" || rc=$?
  echo "$name exit $rc"
  ((rc == 0)) || failed+=("$name")
}

gitlinks() {
  # A committed gitlink (an agent worktree added by mistake) breaks checkout of a reused workspace.
  if git ls-files -s | grep '^160000 '; then
    echo "error: gitlink (submodule entry) committed; remove it with git rm --cached" >&2
    return 1
  fi
}

check integration-tests-in-ci scripts/check-integration-tests-in-ci.sh
check workflows scripts/check-workflows.sh
check module-case-collisions scripts/check-module-case-collisions.sh
check gitlinks gitlinks
check cargo-jobs-truth-table scripts/test-cargo-jobs.sh
check gate-plans scripts/test-gate.sh
check shell-guard-self-tests scripts/test-guards.sh
check restore-script-confirm scripts/test-restore-backup.sh
check e2e-specs-run scripts/check-e2e-specs-run.sh
check spdx-headers scripts/check-spdx-headers.sh
check no-committed-secrets scripts/check-no-committed-secrets.sh
check savings-math scripts/check-savings-math.sh
check docs-registry scripts/check-docs-registry.sh
check docs-images scripts/check-docs-images.sh
check changelog-doc scripts/gen-changelog-doc.sh --check

if ((${#failed[@]} > 0)); then
  echo "FAILED: ${failed[*]}" >&2
  exit 1
fi
