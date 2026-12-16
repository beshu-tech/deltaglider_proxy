#!/usr/bin/env bash
# Mutation testing of the code that changed (issue #195 P2). Nightly CI runs it;
# it is not in the PR gate.
#
#   scripts/mutants-changed.sh --base <rev> [--shard K/N] [--budget SECS] [--out DIR] [--only FILE]
#
# For each Rust file under src/ that changed between <rev> and HEAD, it runs
# `cargo mutants` on the changed lines only (`--in-diff`), with the lib tests of
# the file's module (`cargo test --lib <module>::`). A mutant that no test of
# the module fails is MISSED: a report (missed.md in --out and the job summary),
# never a failure. A broken run (the module's tests fail before any mutation,
# cargo-mutants cannot run) fails the script.
#
# It mutates the checkout IN PLACE (`--in-place`, so the CI build cache is
# used): run it on a clean checkout or a throwaway worktree, never on a tree
# with work in progress. Files are split over shards by their order (`--shard
# 0/2` takes the 1st, 3rd, ...). With --budget, no new file starts after SECS
# seconds; each file's run is also cut at the end of the budget. Skipped files
# are named in the report.
#
# Exit codes of cargo-mutants (0 caught, 2 missed, 3 timeout) are fine; 1 and 4
# (usage, tests fail in the unmutated tree) and any other code are not.
#
# Local proof on one small diff (a clean worktree of the tree):
#   scripts/mutants-changed.sh --base HEAD~1 --budget 900
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
BASE=""; SHARD="0/1"; BUDGET=0; OUT=""; ONLY=""
while [[ $# -gt 0 ]]; do
  case "$1" in
    --base) BASE="$2"; shift 2 ;;
    --shard) SHARD="$2"; shift 2 ;;
    --budget) BUDGET="$2"; shift 2 ;;
    --out) OUT="$2"; shift 2 ;;
    --only) ONLY="$2"; shift 2 ;;
    -h | --help) sed -n 2,30p "$0"; exit 0 ;;
    *) echo "error: unknown option '$1'" >&2; exit 2 ;;
  esac
done
[[ -n "$BASE" ]] || { echo "error: --base is required" >&2; exit 2; }
[[ "$SHARD" =~ ^([0-9]+)/([0-9]+)$ ]] || { echo "error: --shard must be K/N" >&2; exit 2; }
SHARD_K="${BASH_REMATCH[1]}"; SHARD_N="${BASH_REMATCH[2]}"
((SHARD_K < SHARD_N)) || { echo "error: shard $SHARD is out of range" >&2; exit 2; }
command -v cargo-mutants >/dev/null || { echo "error: cargo-mutants is not installed (cargo install cargo-mutants --locked)" >&2; exit 2; }
cd "$ROOT"
git rev-parse --verify --quiet "$BASE^{commit}" >/dev/null || { echo "error: '$BASE' is not a commit" >&2; exit 2; }
[[ -z "$(git status --porcelain --untracked-files=no)" ]] || { echo "error: the tree has uncommitted changes; --in-place would mix them with mutants" >&2; exit 2; }
[[ -n "$OUT" ]] || OUT="$(mktemp -d)"
mkdir -p "$OUT"
OUT="$(cd "$OUT" && pwd)"

# A file that holds no production logic to mutate: tests, the guards, the binary-only
# modules (`cargo test --lib` does not run them).
skip_file() {
  case "$1" in
    src/guards/* | src/main.rs | src/startup.rs | src/demo.rs | src/fuzz_entry.rs | src/source_scan* | src/test_*) return 0 ;;
    *_tests.rs | */tests.rs | */tests/* | *_test.rs) return 0 ;;
  esac
  return 1
}

# src/a/b.rs -> a::b::   src/a/mod.rs -> a::   src/a.rs -> a::
module_filter() {
  local m="${1#src/}"; m="${m%.rs}"; m="${m%/mod}"
  echo "${m//\//::}::"
}

mapfile -t changed < <(git diff --name-only --diff-filter=AM "$BASE" HEAD -- 'src/*.rs' | sort)
files=()
for f in "${changed[@]}"; do
  [[ -z "$ONLY" || "$f" == "$ONLY" ]] || continue
  skip_file "$f" || files+=("$f")
done

START=$SECONDS
: > "$OUT/missed.md"
: > "$OUT/table.md"
{
  echo "| file | mutants | caught | missed | timeout | unviable | status |"
  echo "|---|---:|---:|---:|---:|---:|---|"
} >> "$OUT/table.md"
broken=0; ran=0; skipped=()
idx=-1
for f in "${files[@]}"; do
  idx=$((idx + 1))
  ((idx % SHARD_N == SHARD_K)) || continue
  left=0
  if ((BUDGET > 0)); then
    left=$((BUDGET - (SECONDS - START)))
    if ((left <= 60)); then skipped+=("$f"); continue; fi
  fi
  slug="${f//\//_}"
  diff="$OUT/$slug.diff"
  git diff "$BASE" HEAD -- "$f" > "$diff"
  echo "== $f ($(module_filter "$f")) =="
  rc=0
  cmd=(cargo mutants --in-place --in-diff "$diff" --file "$f" --output "$OUT/$slug" --no-shuffle -- --lib --locked "$(module_filter "$f")")
  if ((BUDGET > 0)); then
    timeout --signal=INT "$left" "${cmd[@]}" || rc=$?
  else
    "${cmd[@]}" || rc=$?
  fi
  ran=$((ran + 1))
  res="$OUT/$slug/mutants.out"
  # A file without a mutant in its diff has no output folder: find then fails.
  [[ -d "$res" ]] || res="$(find "$OUT/$slug" -maxdepth 2 -name outcomes.json -printf '%h\n' 2>/dev/null | head -1 || true)"
  n=0; caught=0; missed=0; timedout=0; unviable=0
  if [[ -n "$res" && -f "$res/outcomes.json" ]]; then
    n="$(jq '[.outcomes[] | select(.scenario != "Baseline")] | length' "$res/outcomes.json")"
    caught="$(jq '.caught // 0' "$res/outcomes.json")"
    missed="$(jq '.missed // 0' "$res/outcomes.json")"
    timedout="$(jq '.timeout // 0' "$res/outcomes.json")"
    unviable="$(jq '.unviable // 0' "$res/outcomes.json")"
    if [[ -s "$res/missed.txt" ]]; then
      { echo "### $f"; echo; echo '```'; cat "$res/missed.txt"; echo '```'; echo; } >> "$OUT/missed.md"
    fi
  fi
  status=ok
  case "$rc" in
    0 | 2 | 3) ;;
    124) status="budget ended" ;;
    *) status="BROKEN (exit $rc)"; broken=1 ;;
  esac
  echo "| $f | $n | $caught | $missed | $timedout | $unviable | $status |" >> "$OUT/table.md"
done

{
  echo "## Mutation testing of the diff since \`$(git rev-parse --short "$BASE")\` (shard $SHARD)"
  echo
  if ((${#files[@]} == 0)); then
    echo "No Rust file with production logic changed."
  else
    cat "$OUT/table.md"
    if ((${#skipped[@]} > 0)); then
      echo; echo "Not run, the time budget ended:"; printf -- '- `%s`\n' "${skipped[@]}"
    fi
    if [[ -s "$OUT/missed.md" ]]; then
      echo; echo "### Missed mutants (no test of the module failed)"; echo; cat "$OUT/missed.md"
    else
      echo; echo "No missed mutant."
    fi
  fi
} > "$OUT/summary.md"
cat "$OUT/summary.md"
[[ -z "${GITHUB_STEP_SUMMARY:-}" ]] || cat "$OUT/summary.md" >> "$GITHUB_STEP_SUMMARY"
if ((broken)); then
  echo "error: a cargo-mutants run was broken (see above); this is not a missed mutant" >&2
  exit 1
fi
