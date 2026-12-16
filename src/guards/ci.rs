// SPDX-License-Identifier: BUSL-1.1

//! Source guards of the release, Docker and CI files.

use crate::source_scan::rel as rel_path;

#[test]
fn deployment_pins_follow_the_proxy_version() {
    // The release PR commits every file release-prep.sh stamps: a hand
    // list in the workflow left out the stamped docs (v2.0.3).
    let workflow = crate::source_scan::read(".github/workflows/prepare-release.yml");
    assert!(
        workflow.contains("git add -u"),
        "prepare-release.yml must stage every file release-prep.sh changes (git add -u)"
    );
    let field = |text: &str, prefix: &str| -> String {
        text.lines()
            .find_map(|l| l.trim().strip_prefix(prefix))
            .unwrap_or_else(|| panic!("no `{prefix}` line"))
            .trim()
            .trim_matches('"')
            .to_string()
    };
    let proxy = field(&crate::source_scan::read("Cargo.toml"), "version = ");
    let crd = crate::source_scan::read("operator/src/crd.rs");
    // A release candidate moves no default: the operator, the chart and the docs keep the
    // last final version (release-prep.sh stamps them at the final), and never name an rc.
    if proxy.contains("-rc.") {
        let chart = crate::source_scan::read("charts/deltaglider-proxy/Chart.yaml");
        let deploy = crate::source_scan::read("operator/deploy/operator.yaml");
        for (name, text) in [
            ("operator/src/crd.rs", &crd),
            ("Chart.yaml", &chart),
            ("operator.yaml", &deploy),
        ] {
            assert!(
                !text.contains("-rc."),
                "{name} names a release candidate: a candidate moves no default"
            );
        }
        return;
    }
    assert!(
        crd.contains(&format!("beshultd/deltaglider_proxy:{proxy}\"")),
        "operator DEFAULT_IMAGE is not the proxy version {proxy}"
    );
    let chart = crate::source_scan::read("charts/deltaglider-proxy/Chart.yaml");
    assert_eq!(field(&chart, "appVersion:"), proxy, "chart appVersion");
    let operator = field(
        &crate::source_scan::read("operator/Cargo.toml"),
        "version = ",
    );
    let deploy = crate::source_scan::read("operator/deploy/operator.yaml");
    assert!(
        deploy.contains(&format!("beshultd/deltaglider-operator:{operator}")),
        "operator/deploy/operator.yaml does not pin operator {operator}"
    );
    // The docs that name one image version (release-prep.sh stamps them
    // too). Every `X.Y.Z` after the prefix is the proxy version.
    for (path, prefix) in [
        (
            "docs/product/how-to/upgrade.md",
            "beshultd/deltaglider_proxy:",
        ),
        ("operator/README.md", "beshultd/deltaglider_proxy:"),
        ("DOCKERHUB.md", "| `"),
        (
            "docs/product/tutorials/first-delta-savings.md",
            "Starting DeltaGlider Proxy v",
        ),
        (
            "examples/docker-compose/secrets.env.example",
            "DGP_IMAGE_TAG=",
        ),
    ] {
        let text = crate::source_scan::read(path);
        let versions: Vec<&str> = text
            .match_indices(prefix)
            .filter_map(|(i, _)| {
                let rest = &text[i + prefix.len()..];
                let end = rest
                    .find(|c: char| !(c.is_ascii_digit() || c == '.'))
                    .unwrap_or(rest.len());
                let v = &rest[..end];
                (v.split('.').count() == 3 && v.split('.').all(|p| !p.is_empty())).then_some(v)
            })
            .collect();
        assert!(!versions.is_empty(), "{path}: no `{prefix}X.Y.Z` to stamp");
        for v in versions {
            assert_eq!(v, proxy, "{path} names {v}, the proxy is {proxy}");
        }
    }
}

/// The release image compiles with the toolchain that rust-toolchain.toml
/// pins. v2.0.0's image build failed because the Dockerfile still pinned
/// rust:1.92 while the AWS SDK needed 1.94.1 and the repo used 1.98.
#[test]
fn dockerfile_rust_matches_the_pinned_toolchain() {
    let toolchain = crate::source_scan::read("rust-toolchain.toml");
    let channel = toolchain
        .lines()
        .find_map(|l| l.trim().strip_prefix("channel = "))
        .expect("rust-toolchain.toml has a channel")
        .trim_matches('"')
        .to_string();
    let minor = channel.rsplitn(2, '.').last().unwrap().to_string();
    // The operator image builds with context operator/, where the root
    // rust-toolchain.toml is not visible: its pin must follow too.
    for path in ["Dockerfile", "operator/Dockerfile"] {
        let dockerfile = crate::source_scan::read(path);
        let pins: Vec<&str> = dockerfile
            .lines()
            .filter_map(|l| l.trim().strip_prefix("FROM rust:"))
            .collect();
        assert!(!pins.is_empty(), "{path} has no FROM rust: stage");
        for pin in pins {
            let version = pin.split('-').next().unwrap();
            assert!(
                version == channel || version == minor,
                "{path} pins rust:{pin}, rust-toolchain.toml pins {channel}: bump them together"
            );
        }
    }
}

/// A step of a job that runs in a `container:` runs under `sh`, not
/// bash, unless it names a shell. `set -o pipefail` fails under `sh`,
/// and the Docker Hub description sync failed that way in v2.0.0 to
/// v2.0.2, hidden by `continue-on-error`.
#[test]
fn container_job_steps_with_bash_syntax_name_their_shell() {
    let shell_of = |v: &serde_yaml::Value| {
        v.get("defaults")
            .and_then(|d| d.get("run"))
            .and_then(|r| r.get("shell"))
            .is_some()
    };
    let mut offenders = Vec::new();
    for file in crate::source_scan::files(".github/workflows", "yml") {
        let rel = rel_path(&file);
        let doc: serde_yaml::Value =
            serde_yaml::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
        let Some(jobs) = doc.get("jobs").and_then(|j| j.as_mapping()) else {
            continue;
        };
        for (name, job) in jobs {
            if job.get("container").is_none() || shell_of(&doc) || shell_of(job) {
                continue;
            }
            let steps = job.get("steps").and_then(|s| s.as_sequence());
            for step in steps.into_iter().flatten() {
                let run = step.get("run").and_then(|r| r.as_str()).unwrap_or("");
                if run.contains("pipefail") && step.get("shell").is_none() {
                    let step_name = step.get("name").and_then(|n| n.as_str());
                    offenders.push(format!("{rel} {name:?} {step_name:?}"));
                }
            }
        }
    }
    assert!(
        offenders.is_empty(),
        "add `shell: bash` to these container-job steps:\n{}",
        offenders.join("\n")
    );
}

/// A UI-only change runs only the lib tests in `scripts/ui-scope-rust-tests.txt`
/// (scripts/change-scope.sh). A lib test that reads a UI source or a docs page
/// and is not in that list would never see the change that breaks it.
#[test]
fn every_lib_test_that_reads_ui_or_docs_runs_in_the_ui_scope() {
    let filters: Vec<String> = crate::source_scan::read("scripts/ui-scope-rust-tests.txt")
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .map(String::from)
        .collect();
    // A path in a string literal, also behind `../` (include_str!).
    let reads_ui_or_docs = |text: &str| {
        text.match_indices('"').any(|(i, _)| {
            let rest = text[i + 1..].trim_start_matches("../");
            ["demo/s3-browser/ui", "docs/product", "docs/dev"]
                .iter()
                .any(|p| rest.starts_with(p))
        })
    };
    let mut missing = Vec::new();
    for file in crate::source_scan::rust_files("src") {
        let rel = rel_path(&file);
        // The binary's modules run in full with `cargo test --bins`.
        if ["src/main.rs", "src/demo.rs", "src/startup.rs"].contains(&rel.as_str()) {
            continue;
        }
        if !reads_ui_or_docs(&std::fs::read_to_string(&file).unwrap()) {
            continue;
        }
        let module = rel
            .trim_start_matches("src/")
            .trim_end_matches(".rs")
            .trim_end_matches("/mod")
            .replace('/', "::");
        if !filters
            .iter()
            .any(|f| format!("{module}::").starts_with(f.as_str()))
        {
            missing.push(format!("{rel} (module {module}::)"));
        }
    }
    assert!(
        missing.is_empty(),
        "add these modules to scripts/ui-scope-rust-tests.txt:\n{}",
        missing.join("\n")
    );
}

fn workflow(path: &str) -> serde_yaml::Value {
    serde_yaml::from_str(&crate::source_scan::read(path)).unwrap_or_else(|e| panic!("{path}: {e}"))
}

/// The steps of job `job` of a workflow, as `(name, step)`.
fn steps_of<'a>(doc: &'a serde_yaml::Value, job: &str) -> Vec<(String, &'a serde_yaml::Value)> {
    let steps = doc["jobs"][job]["steps"]
        .as_sequence()
        .unwrap_or_else(|| panic!("no job {job} with steps: a rename defeated the guard"));
    steps
        .iter()
        .map(|s| (s["name"].as_str().unwrap_or("").to_string(), s))
        .collect()
}

/// A release candidate (`vX.Y.Z-rc.N`) publishes an image with its own tag only, never
/// `X.Y`, `X` or `latest`, and a GitHub prerelease (issue #195 P4).
#[test]
fn release_candidates_never_take_a_final_tag() {
    let doc = workflow(".github/workflows/release.yml");
    let steps = steps_of(&doc, "docker-merge");
    let (_, meta) = steps
        .iter()
        .find(|(n, _)| n == "Docker metadata (tags)")
        .expect("docker-merge has the `Docker metadata (tags)` step");
    let flavor = meta["with"]["flavor"].as_str().unwrap_or("");
    assert!(
        flavor.contains("latest=false"),
        "the metadata action adds `latest` on its own unless flavor says latest=false"
    );
    let tags = meta["with"]["tags"].as_str().expect("tags");
    let mut seen = 0;
    for line in tags.lines().map(str::trim).filter(|l| !l.is_empty()) {
        if line == "type=semver,pattern={{version}}" {
            seen += 1;
            continue;
        }
        assert!(
            line.contains("enable=${{ !contains(github.ref_name, '-') }}"),
            "the Docker tag `{line}` is not off for a release candidate"
        );
    }
    assert_eq!(
        seen, 1,
        "the full-version tag is the one that a release candidate keeps"
    );
    let release = steps_of(&doc, "release");
    let publish = release
        .iter()
        .find(|(n, _)| n == "Create GitHub Release")
        .expect("release has the `Create GitHub Release` step");
    let flag = publish.1["with"]["prerelease"].as_str().unwrap_or("");
    assert!(
        flag.contains("contains(github.ref_name, '-rc.')"),
        "the GitHub Release of an rc is not a prerelease"
    );
    let sync = release
        .iter()
        .find(|(n, _)| n == "Sync DockerHub repository description")
        .expect("release has the Docker Hub description step");
    let cond = sync.1["if"].as_str().unwrap_or("");
    assert!(
        cond.contains("!contains(github.ref_name, '-')"),
        "a release candidate syncs the Docker Hub page"
    );
    let validate = steps_of(&doc, "validate");
    let (_, check) = validate
        .iter()
        .find(|(n, _)| n == "Check that the tag matches Cargo.toml")
        .expect("validate has the tag check");
    crate::source_scan::subject::require_text(
        "release_candidates_never_take_a_final_tag",
        "release.yml validate",
        check["run"].as_str().unwrap_or(""),
        &["(-rc\\.[0-9]+)?$"],
    );
}

/// No release tag without a green CI run: the tag-on-merge job asks for one on the PR head
/// BEFORE it pushes the tag, and the release asks again on the tagged commit.
#[test]
fn a_release_tag_needs_a_green_ci_run() {
    let doc = workflow(".github/workflows/tag-on-merge.yml");
    let steps = steps_of(&doc, "tag");
    let pos = |needle: &str| {
        steps
            .iter()
            .position(|(_, s)| s["run"].as_str().is_some_and(|r| r.contains(needle)))
            .unwrap_or_else(|| panic!("tag-on-merge.yml has no step that runs `{needle}`"))
    };
    assert!(
        pos("scripts/require-green-ci.sh") < pos("git push origin"),
        "tag-on-merge.yml must check CI before it pushes the tag"
    );
    let release = workflow(".github/workflows/release.yml");
    let verify = steps_of(&release, "verify-ci");
    assert!(
        verify.iter().any(|(_, s)| s["run"]
            .as_str()
            .is_some_and(|r| r.contains("scripts/require-green-ci.sh"))),
        "release.yml verify-ci must run scripts/require-green-ci.sh"
    );
    crate::source_scan::subject::require_text(
        "a_release_tag_needs_a_green_ci_run",
        "scripts/require-green-ci.sh",
        &crate::source_scan::read("scripts/require-green-ci.sh"),
        &["conclusion == \"success\"", "skipped"],
    );
}

/// The merge gate runs no RustSec or cargo-deny check, so the release refuses a known
/// advisory in `verify-ci`: the same commands as the nightly `supply-chain` job.
#[test]
fn the_release_gate_runs_the_supply_chain_checks() {
    let release = workflow(".github/workflows/release.yml");
    let verify = steps_of(&release, "verify-ci");
    let run = verify
        .iter()
        .filter_map(|(_, s)| s["run"].as_str())
        .find(|r| r.contains("cargo audit"))
        .expect("release.yml verify-ci has no step that runs `cargo audit`: restore the supply-chain step");
    crate::source_scan::subject::require_text(
        "the_release_gate_runs_the_supply_chain_checks",
        ".github/workflows/release.yml (verify-ci)",
        run,
        &[
            "docker login ghcr.io",
            "cargo audit",
            "cargo deny check",
            "cargo deny --manifest-path operator/Cargo.toml check advisories",
        ],
    );
    let nightly = crate::source_scan::read(".github/workflows/test-all-nightly.yml");
    for cmd in ["cargo audit", "cargo deny check"] {
        assert!(
            nightly.contains(cmd),
            "the nightly supply-chain job runs `{cmd}`"
        );
    }
}
