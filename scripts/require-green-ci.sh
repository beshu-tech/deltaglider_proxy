#!/usr/bin/env bash
# Exit 0 only when ci.yml has a successful run for a commit with no skipped job.
#
#   GH_TOKEN=... GITHUB_REPOSITORY=o/r scripts/require-green-ci.sh <sha> [wait-seconds]
#
# Wait 0 (default): one look, no wait. A positive wait polls while a run is
# active or none exists yet. A run that skipped a job (`[skip-integration]`, or
# a pull request run outside its change scope) proves nothing: exit 1.
# Used by release.yml (verify-ci) and tag-on-merge.yml (the PR head).
# CI_POLL_SECS (default 30) sets the pause between polls; GITHUB_API_URL the API.
set -euo pipefail

sha="${1:?usage: $0 <sha> [wait-seconds]}"
wait_secs="${2:-0}"
api="${GITHUB_API_URL:-https://api.github.com}"
repo="${GITHUB_REPOSITORY:?GITHUB_REPOSITORY is not set}"
poll="${CI_POLL_SECS:-30}"
[[ "$sha" =~ ^[0-9a-f]{40}$ ]] || { echo "::error::'$sha' is not a full commit SHA" >&2; exit 1; }

get() {
  curl -fsSL \
    -H "Authorization: Bearer ${GH_TOKEN:?GH_TOKEN is not set}" \
    -H "Accept: application/vnd.github+json" \
    -H "X-GitHub-Api-Version: 2022-11-28" "$1"
}

deadline=$((SECONDS + wait_secs))
while true; do
  runs_json="$(get "${api}/repos/${repo}/actions/workflows/ci.yml/runs?head_sha=${sha}&per_page=20")"
  # Newest successful run first; the first one that skipped no job proves the commit.
  successes="$(jq -c '
    .workflow_runs
    | map(select(.status == "completed" and .conclusion == "success"))
    | sort_by(.created_at) | reverse | .[]' <<< "$runs_json")"
  bad=""
  while IFS= read -r run; do
    [[ -n "$run" ]] || continue
    run_id="$(jq -r .id <<< "$run")"
    url="$(jq -r .html_url <<< "$run")"
    # An integration job that did not succeed counts as skipped too.
    skipped="$(get "${api}/repos/${repo}/actions/runs/${run_id}/jobs?per_page=100" \
      | jq '[.jobs[] | select(.conclusion == "skipped" or ((.name | startswith("Integration Tests")) and .conclusion != "success"))] | length')"
    if [[ "$skipped" -eq 0 ]]; then
      echo "CI passed for ${sha}: ${url}"
      [[ -z "${GITHUB_OUTPUT:-}" ]] || echo "ci_run_url=${url}" >> "$GITHUB_OUTPUT"
      exit 0
    fi
    bad="${bad:+$bad }${url}"
  done <<< "$successes"
  if [[ -n "$bad" ]]; then
    echo "::error::every successful CI run skipped a job (\`[skip-integration]\` or a change scope?), so none proves ${sha}: ${bad}" >&2
    exit 1
  fi

  active="$(jq '[.workflow_runs[] | select(.status != "completed")] | length' <<< "$runs_json")"
  failed="$(jq '[.workflow_runs[] | select(.status == "completed" and (.conclusion | IN("failure", "cancelled", "timed_out", "action_required")))] | length' <<< "$runs_json")"
  total="$(jq '.workflow_runs | length' <<< "$runs_json")"

  if [[ "$SECONDS" -ge "$deadline" ]]; then
    echo "::error::no successful CI run for ${sha}: ${total} run(s), ${active} active, ${failed} failed/cancelled/timed out" >&2
    exit 1
  fi
  if [[ "$active" -eq 0 && "$failed" -gt 0 ]]; then
    echo "::error::CI has no successful run for ${sha}; the runs failed, were cancelled or timed out" >&2
    jq -r '.workflow_runs[] | "- \(.status) / \(.conclusion // "n/a"): \(.html_url)"' <<< "$runs_json" >&2
    exit 1
  fi
  echo "Waiting for CI on ${sha}: ${total} run(s), ${active} active, ${failed} failed, 0 successful"
  sleep "$poll"
done
