# Releasing

*Release process, tagging, and Docker builds*

How to cut a new release. Three workflows handle the full lifecycle so the
operator's job is "click Run, review the PR, merge."

```text
┌──────────────────────────┐  workflow_dispatch
│ prepare-release.yml      │ ───────────────────► PR titled
│   bump Cargo.toml        │                      `chore(release): vX.Y.Z`
│   roll CHANGELOG         │
│   open PR                │
└──────────────────────────┘
                                 reviewer merges PR
                                 ▼
┌──────────────────────────┐
│ tag-on-merge.yml         │
│   read PR title          │ ───────────────────► tag `vX.Y.Z` pushed
│   tag merge commit       │
│   push tag               │
└──────────────────────────┘
                                 tag push fires
                                 ▼
┌──────────────────────────┐
│ release.yml              │
│   CI gate + audit/deny   │
│   tag == Cargo.toml      │
│   4-target binaries      │
│   multi-arch Docker      │
│   GitHub Release         │ ───────────────────► artifacts on
│   SBOM + attestation     │                      DockerHub & GH Releases
│   sync DOCKERHUB.md      │
└──────────────────────────┘
```

## Release candidate and soak

Cut a release candidate (rc) before each minor or major release, and before any
patch that changes storage, locking, encryption or the request path. A patch for
a documentation or UI defect can skip it.

1. Run **Prepare Release** with `bump` set to `X.Y.Z-rc.1` (for example
   `2.4.0-rc.1`). The script changes only `Cargo.toml` and `Cargo.lock`. It does
   not roll the CHANGELOG, and it does not move the operator, the Helm chart or
   the docs that name an image version. Those defaults keep the last final version.
2. Merge the PR. `tag-on-merge.yml` tags `vX.Y.Z-rc.1`, and `release.yml` runs.
3. For a tag with `-rc.N`, `release.yml` does the following:
   - It pushes the Docker image tag `X.Y.Z-rc.N` only. It never pushes `X.Y`, `X`
     or `latest`.
   - It marks the GitHub Release as a prerelease, with the Unreleased CHANGELOG
     entries as the body.
   - It does not touch the Docker Hub description.
4. Soak the image on staging, as described below.
5. If the soak finds a defect, fix it on `main` and run **Prepare Release** with
   `X.Y.Z-rc.2`. The soak starts again.
6. When a candidate passes, run **Prepare Release** with the explicit final version
   `X.Y.Z`. This stamps the CHANGELOG and every pin, as for any release.

`patch`, `minor` and `major` are refused while `Cargo.toml` holds a candidate:
name the next version.

### Soak checklist

A candidate stays on staging for at least 24 hours. During that time:

- Run the staging proxy on the candidate image with a copy of the production
  configuration. Keep the storage state of staging, so that an old object, an
  old multipart upload and an old config database are read by the new binary.
- Run `scripts/test-prod-config.sh` with the candidate's release binary against
  the production state.
  The script cuts the network (`unshare`) so that the real backend credentials
  cannot reach a real backend. It needs the `${env:NAME}` variables of the
  YAML in its environment, for example under `doppler run`.
- Read the `/_/metrics` gauges after 24 hours. The spool use, the memory budget
  and the disk gauges must return to their idle values. The request error
  counters (`deltaglider_http_requests_total` with status 5xx) must stay flat.
- Run `scripts/perf-compare.sh` (see [performance-checks.md](performance-checks.md)) on a quiet host (`uptime`) with the previous final tag as
  the A side. A slowdown above the spread of the run needs an explanation in the
  release PR.
- Read the logs of staging for warnings that the previous release did not print.

The final tag is allowed only when every item has a written result in the release PR.

## The CI gate of the release PR

`tag-on-merge.yml` refuses to tag when the head commit of the release PR has no
successful `ci.yml` run, or when the only successful runs skipped a job. It uses
`scripts/require-green-ci.sh`, the same script that the `verify-ci` job of
`release.yml` runs for the tagged commit. The job waits up to 30 minutes for a
run that is still active. A refusal leaves no tag.

When CI turns green after a refusal, run the `Tag on Release Merge` job again:
GitHub → Actions → the `Tag on Release Merge` run of the merged PR → **Re-run
all jobs**. It reads the state of CI at that moment.

A pull request run skips the jobs outside its change scope
(`scripts/change-scope.sh`). A release candidate PR changes only `Cargo.toml` and
`Cargo.lock`, so its pull request run skips the frontend jobs and the gate
refuses it. Before the merge, start a full run on the head of the PR branch
(a manual run always runs everything), and wait until it is green:

```bash
gh workflow run ci.yml --ref release/vX.Y.Z-rc.N
```

A final release PR changes the operator and Helm pins, so its pull request run
is a full run and needs nothing more. If neither case applies, fix the cause on
`main`, then tag by hand as described under "Manual fallback".

## Prerequisites

- Push access to `main` branch (only required to merge the prepare-release PR).
- All CI checks passing on `main` before kicking off a release.
- DockerHub secrets configured in GitHub repo settings (`DOCKERHUB_USERNAME`,
  `DOCKERHUB_TOKEN`). The token needs Read & Write scope on the repo so the
  description-sync step can PATCH `DOCKERHUB.md` into the hub UI.

## Quick path (recommended)

### 1. Run `Prepare Release`

GitHub → Actions → **Prepare Release** → Run workflow.

Pick a `bump`:
- `patch` — bug fixes only
- `minor` — new features, new metrics, new config options
- `major` — breaking S3 API or storage-format changes
- explicit `X.Y.Z` — when you want a specific version (e.g. `1.0.0`)

The workflow runs [`scripts/release-prep.sh`](../../scripts/release-prep.sh)
which:
- Bumps `Cargo.toml` and refreshes `Cargo.lock`.
- Renames `## Unreleased` in `CHANGELOG.md` to `## vX.Y.Z — YYYY-MM-DD` and
  inserts a fresh empty `## Unreleased` block above it.
- Opens a PR titled `chore(release): vX.Y.Z`.

### 2. Review the PR

This is the human checkpoint. Read the diff, edit the CHANGELOG section under
`## vX.Y.Z` if the auto-rolled content needs polish — e.g. promote a buried
fix into the headline, drop noise, add a "Breaking changes" section.

If you need to update other doc files for this release (`docs/product/...`,
`README.md`, `CLAUDE.md`), push the edits onto the same `release/vX.Y.Z`
branch — they ship as part of the release commit.

CI runs against the PR. Wait for green before merging.

### 3. Merge

Standard merge into `main`. `tag-on-merge.yml` picks it up:
- Parses `vX.Y.Z` from the PR title.
- Cross-checks against `Cargo.toml` (refuses if they disagree — defends
  against a hand-edited PR that drifted).
- Tags the merge commit with `vX.Y.Z`.
- Refuses unless the PR head has a green `ci.yml` run (see "The CI gate of the
  release PR").
- Pushes the tag.

### 4. `release.yml` runs

The tag push fires the existing release pipeline (5 stages, ~50–70 min
total). Monitor with `gh run list --limit 1` and `gh run watch`.

The macOS targets build only in this pipeline. The merge gate runs on Linux,
so a defect that only macOS shows (for example two UI module paths that differ
only in case, which a case-insensitive filesystem resolves to one file) first
fails here. `scripts/check-module-case-collisions.sh` in the merge gate catches
that class before the tag.

When done:
- GitHub Release exists with binaries + checksums + SBOM.
- DockerHub has `:X.Y.Z`, `:X.Y`, `:X`, `:latest` (a release candidate has only
  `:X.Y.Z-rc.N`).
- DockerHub repo description matches `DOCKERHUB.md` in the tagged commit.
- Build provenance attestation published.

### 5. Verify

```bash
gh release view vX.Y.Z
docker manifest inspect beshultd/deltaglider_proxy:X.Y.Z
docker pull beshultd/deltaglider_proxy:X.Y.Z
```

Smoke-test the new image (`docker run --rm -p 9000:9000 ...`, hit `/_/health`).

## Manual fallback

If for any reason the automated flow can't run (workflow disabled, CI broken
in a way that blocks `prepare-release` itself), you can do everything by hand:

1. On `main`, run the script locally:

   ```bash
   scripts/release-prep.sh patch   # or minor / major / X.Y.Z
   git checkout -b release/vX.Y.Z
   git add Cargo.toml Cargo.lock CHANGELOG.md
   git commit -m "chore(release): vX.Y.Z"
   git push origin release/vX.Y.Z
   gh pr create --base main --title "chore(release): vX.Y.Z" \
       --body "manual fallback prepare"
   ```

2. Merge the PR. `tag-on-merge.yml` still runs, so the rest is automated
   from there.

3. If `tag-on-merge.yml` is also broken, tag the merge commit by hand:

   ```bash
   git checkout main
   git pull
   git tag vX.Y.Z
   git push origin vX.Y.Z
   ```

   The tag push fires `release.yml` exactly the same way.

## What the pipeline does automatically

You do NOT need to do any of this manually:

| Step | Automated by |
|------|--------------|
| Version bump in `Cargo.toml`/`Cargo.lock` on `main` | [`.github/workflows/prepare-release.yml`](../../.github/workflows/prepare-release.yml) via [`scripts/release-prep.sh`](../../scripts/release-prep.sh) |
| `## Unreleased` → `## vX.Y.Z — date` rewrite in CHANGELOG | [`scripts/release-prep.sh`](../../scripts/release-prep.sh) |
| Open release PR with diff for review | [`.github/workflows/prepare-release.yml`](../../.github/workflows/prepare-release.yml) |
| Tag the merge commit and push the tag | [`.github/workflows/tag-on-merge.yml`](../../.github/workflows/tag-on-merge.yml) |
| Version check: the tag must equal the `Cargo.toml` version | [`.github/workflows/release.yml`](../../.github/workflows/release.yml) — the `validate` job refuses a mismatch; it never rewrites `Cargo.toml`, because cargo would then rewrite `Cargo.lock` and the binary would not be the commit that CI tested. [`scripts/release-prep.sh`](../../scripts/release-prep.sh) makes the bump before the tag exists. |
| UI build (`npm ci && npm run build`) | [`.github/workflows/release.yml`](../../.github/workflows/release.yml) — runs in each build job |
| Supply-chain check (`cargo audit`, `cargo deny check`, operator advisories) | [`.github/workflows/release.yml`](../../.github/workflows/release.yml) — the `verify-ci` job, after the CI wait, in the builder image; a RustSec advisory stops the release |
| Binary compilation (4 targets) | [`.github/workflows/release.yml`](../../.github/workflows/release.yml) — Linux x86/ARM, macOS Intel/ARM |
| Binary stripping | [`.github/workflows/release.yml`](../../.github/workflows/release.yml) — `strip` on each binary |
| Image vulnerability scan (before the push) | [`scripts/scan-image.sh`](../../scripts/scan-image.sh), called by the `docker-build` job in [`release.yml`](../../.github/workflows/release.yml) and by the `image-and-chart` job of the nightly. A fixable HIGH or CRITICAL finding stops the release. |
| Docker multi-arch build + push | [`.github/workflows/release.yml`](../../.github/workflows/release.yml) — native `amd64`/`arm64` builds plus manifest merge |
| Docker tags (semver cascade) | [`.github/workflows/release.yml`](../../.github/workflows/release.yml) — `X.Y.Z`, `X.Y`, `X`, `latest`; for `-rc.N` only `X.Y.Z-rc.N` |
| SHA256 checksums | [`.github/workflows/release.yml`](../../.github/workflows/release.yml) — `sha256sum` on all archives |
| SBOM generation | [`.github/workflows/release.yml`](../../.github/workflows/release.yml) — `cargo sbom` (SPDX JSON) |
| Build provenance attestation | [`.github/workflows/release.yml`](../../.github/workflows/release.yml) — GitHub attestation action |
| GitHub Release creation | [`.github/workflows/release.yml`](../../.github/workflows/release.yml) — with auto-generated release notes |
| DockerHub repo description | [`.github/workflows/release.yml`](../../.github/workflows/release.yml) — PATCH `DOCKERHUB.md` via the v2 API |

## Edge image (beta only)

`edge.yml` builds an image of every `main` commit whose `CI` run passed. It builds the
`linux/amd64` image the same way as `release.yml`, scans it with `scripts/scan-image.sh`, and
pushes the scanned image as `beshultd/deltaglider_proxy:edge` and
`beshultd/deltaglider_proxy:edge-<12-char sha>`. It never pushes `latest` or a version tag. The
OCI label `org.opencontainers.image.revision` holds the full commit sha. When a newer commit
exists on `main`, the run of an older commit skips the push.

The edge image is for the beta app (`dgp-beta.serve.beshu.tech`) only. Do not run it in
production. A systemd timer on the coolify24 host (`dgp-beta-edge.timer`, every 5 minutes) reads
the digest of the `edge` tag from Docker Hub. When the digest changed, it sets the image tag of
the beta app in Coolify to `edge`, forces a deploy, and waits for `/_/ready`. No Coolify secret
is stored in GitHub. The script refuses every Coolify app except the beta app, and it does not
retry a failed digest within one hour.

To stop the beta from following `main`, run `systemctl disable --now dgp-beta-edge.timer` on
coolify24. To stop the image builds, disable the `Edge image` workflow in GitHub.

## Version numbering

We use [semver](https://semver.org/):

- **MAJOR** (`X.0.0`): Breaking S3 API changes, storage format changes
  requiring migration.
- **MINOR** (`0.X.0`): New features, new metrics, new config options,
  significant bug fixes.
- **PATCH** (`0.0.X`): Bug fixes, documentation, performance improvements.

`Cargo.toml` on `main` and the latest tag stay in sync because the bump lands
in the prepare-release PR BEFORE the tag is created. That eliminates the old
"sync version after release" bookkeeping commit.

## Troubleshooting

### Prepare-release PR opens but CHANGELOG section is empty / wrong

You forgot to land any `## Unreleased` entries between releases. The script
moves whatever is under `## Unreleased` into the dated section verbatim, so an
empty Unreleased gives an empty release section. Fix it on the PR branch
(edit CHANGELOG, push) before merging — CI re-runs and the PR keeps working.

### `tag-on-merge.yml` skipped after merge

The PR title has to match `chore(release): vX.Y.Z` exactly. If you renamed
the PR mid-review, the regex check fails and tagging is skipped (silently —
intentional, to avoid auto-tagging unrelated PRs). Tag manually:

```bash
git checkout main && git pull
git tag vX.Y.Z
git push origin vX.Y.Z
```

### `tag-on-merge.yml` refuses with "Cargo.toml says X but PR title says Y"

Someone edited `Cargo.toml` on the PR branch without keeping the title in
sync, OR rebased the branch onto a `Cargo.toml` change that hadn't accounted
for the bump. Fix the inconsistency on the merged commit:

```bash
git checkout main && git pull
# Hand-edit Cargo.toml to the right version, regenerate Cargo.lock
git commit -am "chore(release): align Cargo.toml to vX.Y.Z"
git tag vX.Y.Z && git push origin vX.Y.Z
```

### CI Gate (inside `release.yml`) fails

Fix the issue on `main`, push, then move the tag forward:

```bash
git push origin main
git tag -d vX.Y.Z
git push origin :refs/tags/vX.Y.Z
git tag vX.Y.Z
git push origin vX.Y.Z
```

### Image scan fails

`scripts/scan-image.sh` found a HIGH or CRITICAL vulnerability that Debian has
fixed. Re-run the job: the build takes the new package with a fresh `APT_REFRESH`.
If the fix is not in the Debian security repository yet, the scan passes, because
it ignores findings without a fix. To waive a finding that the proxy cannot reach,
add a line with the id and the reason to `.trivyignore`.

The script runs a pinned trivy binary (version and sha256 inside the script), not the trivy
container: the homelab runners cannot unpack the container image. To update trivy, change the
version and both sums together. The binary and the vulnerability DB are cached in
`~/.cache/dgp-trivy` on the runner.

### Docker build times out

The multi-arch Docker build can take 30–55 minutes. This is normal. If it
fails:

1. Check the job logs for OOM or disk space issues.
2. Re-run the failed job from the GitHub Actions UI.

### Attestation hangs

The `attest-build-provenance` step contacts Sigstore's infrastructure. If it
hangs on a self-hosted runner, it may be a network issue. The Docker images
and binaries are already published at this point — the release is usable even
if attestation fails.

### DockerHub description sync fails

Doesn't fail the release (`continue-on-error: true`). Causes:

- `DOCKERHUB_TOKEN` doesn't have Read & Write scope on the repo. Rotate the
  token in the secrets store.
- DockerHub auth API is down. The release is fine; sync the description by
  hand: hub.docker.com → repo → "Manage repository" → paste `DOCKERHUB.md`.

### Wrong version tagged

```bash
# Delete remote tag
git push origin :refs/tags/vX.Y.Z
# Delete local tag
git tag -d vX.Y.Z
# Re-trigger via prepare-release.yml with the correct version,
# OR tag manually at the right commit:
git tag vX.Y.Z <correct-commit-sha>
git push origin vX.Y.Z
```
