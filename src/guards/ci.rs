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
