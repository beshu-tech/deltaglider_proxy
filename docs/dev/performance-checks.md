# Performance and mutation checks

*Two nightly jobs that no merge gate runs*

The merge gate checks correctness. These two checks look for a slowdown and for
tests that would not notice a defect. Both run in the nightly workflow
(`.github/workflows/test-all-nightly.yml`) and both can run by hand.

## Performance: `scripts/perf-compare.sh`

The script compares two release binaries, A and B, on the filesystem backend. It
starts one proxy for each side. Round 1 measures A and then B, round 2 measures B
and then A, and so on, so that a drift of the host hits both sides. Each round
runs PUT, GET, LIST, a multipart upload, delta PUT and delta GET. The table shows,
for each workload, the median of the per-round difference in percent (positive
means that B is slower) and the spread from the lowest to the highest round. A
difference inside the spread, or below 5 percent, is "within noise".

The real run, on a quiet host (check `uptime` first):

```bash
scripts/perf-compare.sh --a v2.1.0 --b tree --rounds 7 --out ~/.cache/claude-work/perf
```

`--a` takes a release tag (the script downloads the Linux binary and checks it
against `SHA256SUMS.txt`) or the path of a binary. `--b tree` builds this tree
with `cargo build --profile dist`. `v2.1.0` is the only `v2.1.x` tag. Use `--a v2.3.3`
to compare with the latest release.

### What can fail the job

Wall-clock time never fails a job. A slower B is a `::warning::` line and a line in
the job summary, and `results.json` is a nightly artifact. Two things fail the job:

- A broken run, for example a proxy that does not start or an HTTP error.
- With `--check`, a change of the deterministic values against
  `docs/benchmark/perf-baseline.json`. These are the request count of the run and the
  stored bytes (and so the byte ratio). They do not depend on the host.

The nightly job builds this commit, downloads the latest final release as A, and runs
both on the same runner. The workload of the nightly job is smaller than the default
one (see the command in the workflow). When the proxy changes a deterministic value
on purpose, refresh the baseline with the same options plus `--update-baseline`, and
say why in the commit message.

## Mutation testing: `scripts/mutants-changed.sh`

`cargo mutants` changes the code in small ways (a `+` becomes a `-`, a function body
becomes `Default::default()`) and runs the tests. A mutant that no test fails is
"missed": the tests do not check that line.

The nightly job mutates only the lines that changed since the last green nightly (at
most three days back, else the last 24 hours). For each changed file under `src/` it
runs the lib tests of that module only (`cargo test --lib <module>::`). A defect
that only an integration test in `tests/` would catch shows as missed, so read a
missed mutant as a question, not as a verdict.

A missed mutant is a report in the job summary and in the `mutants-report` artifact. It
never turns the nightly red. A broken run does: the tests of the module fail before
any mutation, or `cargo mutants` cannot run.

By hand, on a clean checkout or a throw-away worktree (the tool changes the files in
place):

```bash
scripts/mutants-changed.sh --base HEAD~1 --budget 900
```
