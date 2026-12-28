// SPDX-License-Identifier: BUSL-1.1

//! Integration tests for the Phase 4 admin-API CLI wrappers
//! (`config apply`, `admission trace`).
//!
//! Each test spawns a real `TestServer`, invokes the CLI binary via
//! `CARGO_BIN_EXE_deltaglider_proxy`, and asserts exit code + output.
//! Purpose is to cover the wire-level behaviour: env-var discipline,
//! cookie-based session flow, error mapping → exit codes.

use crate::common;

use common::TestServer;

/// Known-good bcrypt hash for plaintext "dgptest". Verified via the
/// bcrypt crate; the test harness threads it into the server via
/// `TestServer` (whose builder sets the hash file directly).
///
/// We don't go through the env var because `--config` skips
/// `apply_env_overrides` — that's a pre-existing Config loader quirk
/// outside this CLI's scope. The TestServer harness writes the hash to
/// the bootstrap-hash file directly which the server honours regardless
/// of load path.
const TEST_PASSWORD: &str = common::TEST_BOOTSTRAP_PASSWORD;

#[tokio::test]
async fn test_config_apply_happy_path() {
    let server = TestServer::builder()
        .auth("CLIAPPLYK", "CLIAPPLYS")
        .max_delta_ratio(0.75)
        .build()
        .await;
    let endpoint = server.endpoint();

    // Get a canonical YAML, flip max_delta_ratio, apply back.
    let exported = {
        let admin = common::admin_http_client(&endpoint).await;
        admin
            .get(format!("{}/_/api/admin/config/export", endpoint))
            .send()
            .await
            .unwrap()
            .text()
            .await
            .unwrap()
    };
    let modified = exported
        .lines()
        .map(|line| {
            if line.starts_with("max_delta_ratio:") {
                "max_delta_ratio: 0.25".to_string()
            } else {
                line.to_string()
            }
        })
        .collect::<Vec<_>>()
        .join("\n");

    let yaml_path = tempfile::NamedTempFile::new().unwrap();
    std::fs::write(yaml_path.path(), modified).unwrap();

    let output = common::proxy_binary()
        .current_dir(std::env::temp_dir())
        .args([
            "config",
            "apply",
            yaml_path.path().to_str().unwrap(),
            "--server",
            &endpoint,
        ])
        .env("DGP_BOOTSTRAP_PASSWORD", TEST_PASSWORD)
        .output()
        .unwrap();
    assert_eq!(
        output.status.code(),
        Some(0),
        "stdout: {}, stderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("applied: yes"),
        "expected 'applied: yes' in stderr, got: {stderr}"
    );
}

/// Review X4: `config apply` prints the warnings that the running config
/// already produces (`existing_warnings`), so a standing warning (here a
/// `legacy_key_id` without its key) shows on every apply, also one that
/// changes nothing.
#[tokio::test]
async fn test_config_apply_prints_the_existing_warnings() {
    let server = TestServer::builder()
        .auth("CLIWARNK", "CLIWARNS")
        .build()
        .await;
    let endpoint = server.endpoint();
    let admin = common::admin_http_client(&endpoint).await;
    let resp = admin
        .put(format!("{endpoint}/_/api/admin/config/section/storage"))
        .json(
            &common::default_encryption_patch(
                &admin,
                &endpoint,
                serde_json::json!({
                    "mode": "aes256-gcm-proxy",
                    "key": "11".repeat(32),
                    "key_id": "cli-warn",
                    "legacy_key_id": "cli-retired",
                }),
            )
            .await,
        )
        .send()
        .await
        .unwrap();
    assert!(resp.status().is_success(), "{}", resp.text().await.unwrap());
    let exported = admin
        .get(format!("{endpoint}/_/api/admin/config/export"))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    let yaml_path = tempfile::NamedTempFile::new().unwrap();
    std::fs::write(yaml_path.path(), exported).unwrap();
    let output = common::proxy_binary()
        .current_dir(std::env::temp_dir())
        .args([
            "config",
            "apply",
            yaml_path.path().to_str().unwrap(),
            "--server",
            &endpoint,
        ])
        .env("DGP_BOOTSTRAP_PASSWORD", TEST_PASSWORD)
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(0), "stderr: {stderr}");
    assert!(
        stderr.contains("warning (already in the running config): ")
            && stderr.contains("sets encryption.legacy_key_id but no legacy_key"),
        "the standing warning of the running config is printed: {stderr}"
    );
}

/// N3: `config lint` and `config apply` refuse a file that still has the
/// removed `encryption.plaintext_reads`, with an error that names the
/// field and says what to do; the apply sends nothing to the server.
#[tokio::test]
async fn test_config_lint_and_apply_refuse_the_removed_plaintext_reads() {
    let server = TestServer::builder()
        .auth("CLIREMK", "CLIREMS")
        .build()
        .await;
    let endpoint = server.endpoint();
    let yaml_path = tempfile::NamedTempFile::new().unwrap();
    std::fs::write(
        yaml_path.path(),
        format!(
            "storage:\n  backends:\n    - name: default\n      type: filesystem\n      path: /tmp/dgp-cli-removed\n      encryption:\n        mode: aes256-gcm-proxy\n        key: \"{}\"\n        plaintext_reads: serve\n",
            "22".repeat(32)
        ),
    )
    .unwrap();
    let path = yaml_path.path().to_str().unwrap();
    for args in [
        vec!["config", "lint", path],
        vec!["config", "apply", path, "--server", &endpoint],
    ] {
        let output = common::proxy_binary()
            .current_dir(std::env::temp_dir())
            .args(&args)
            .env("DGP_BOOTSTRAP_PASSWORD", TEST_PASSWORD)
            .output()
            .unwrap();
        let all = format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        assert_ne!(output.status.code(), Some(0), "{args:?}: {all}");
        assert!(
            all.contains("encryption.plaintext_reads was removed")
                && all.contains("delete this line"),
            "{args:?}: {all}"
        );
    }
    let admin = common::admin_http_client(&endpoint).await;
    let config: serde_json::Value = admin
        .get(format!("{endpoint}/_/api/admin/config"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(!config.to_string().contains("aes256-gcm-proxy"), "{config}");
}

#[tokio::test]
async fn test_config_apply_missing_password_exits_7() {
    // With DGP_BOOTSTRAP_PASSWORD unset, the CLI must refuse to run and
    // return the documented EXIT_AUTH (7). Never try to connect, never
    // leak anything in argv.
    let yaml_path = tempfile::NamedTempFile::new().unwrap();
    std::fs::write(
        yaml_path.path(),
        "listen_addr: \"127.0.0.1:9999\"\nbackend:\n  type: filesystem\n  path: /tmp/dgp-x\n",
    )
    .unwrap();

    let output = common::proxy_binary()
        .current_dir(std::env::temp_dir())
        .args(["config", "apply", yaml_path.path().to_str().unwrap()])
        // Explicitly clear the env var; rustc inherits the parent environment
        // so a shell export could otherwise leak in.
        .env_remove("DGP_BOOTSTRAP_PASSWORD")
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(7));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("DGP_BOOTSTRAP_PASSWORD"),
        "expected env-var hint in stderr, got: {stderr}"
    );
}

#[tokio::test]
async fn test_config_apply_wrong_password_exits_7() {
    let server = TestServer::builder()
        .auth("CLIWRONGK", "CLIWRONGS")
        .build()
        .await;

    let yaml_path = tempfile::NamedTempFile::new().unwrap();
    std::fs::write(yaml_path.path(), "listen_addr: \"127.0.0.1:9999\"\n").unwrap();

    let output = common::proxy_binary()
        .current_dir(std::env::temp_dir())
        .args([
            "config",
            "apply",
            yaml_path.path().to_str().unwrap(),
            "--server",
            &server.endpoint(),
        ])
        .env("DGP_BOOTSTRAP_PASSWORD", "definitely-not-the-password")
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(7));
}

#[tokio::test]
async fn test_config_apply_empty_file_rejected_before_hitting_server() {
    // Empty YAML would deserialize to Config::default() on the server and
    // silently reset every field. The CLI catches this pre-flight so the
    // server never even sees the request.
    let yaml_path = tempfile::NamedTempFile::new().unwrap();
    std::fs::write(yaml_path.path(), "   \n\n   \n").unwrap();

    let output = common::proxy_binary()
        .current_dir(std::env::temp_dir())
        .args(["config", "apply", yaml_path.path().to_str().unwrap()])
        .env("DGP_BOOTSTRAP_PASSWORD", TEST_PASSWORD)
        .output()
        .unwrap();
    // We never reach the server (whose URL we didn't even provide), so
    // the error comes from the pre-flight empty-body check in
    // apply_async. Exit code 6 = REJECTED (server-rejected semantics;
    // used here because the guard models the same contract — "the
    // request was not honoured").
    assert_eq!(output.status.code(), Some(6));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("empty"),
        "expected 'empty' in stderr, got: {stderr}"
    );
}

#[tokio::test]
async fn test_admission_trace_smoke() {
    let server = TestServer::builder()
        .auth("CLITRACEK", "CLITRACES")
        .build()
        .await;

    let output = common::proxy_binary()
        .current_dir(std::env::temp_dir())
        .args([
            "admission",
            "trace",
            "--method",
            "GET",
            "--path",
            "/some-bucket/some-key",
            "--server",
            &server.endpoint(),
        ])
        .env("DGP_BOOTSTRAP_PASSWORD", TEST_PASSWORD)
        .output()
        .unwrap();
    assert_eq!(
        output.status.code(),
        Some(0),
        "stdout: {}, stderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    // Output is JSON — parse it to verify shape.
    let body: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(body["admission"]["decision"], "continue");
    assert_eq!(body["resolved"]["method"], "GET");
    assert_eq!(body["resolved"]["bucket"], "some-bucket");
}

#[tokio::test]
async fn test_admission_trace_matches_public_prefix_after_apply() {
    // End-to-end dogfood: use `config apply` to install a public prefix,
    // then use `admission trace` to verify the chain rebuilt and the
    // synthesised block is live. Both subcommands under test, one
    // running against the other's side effects.
    let server = TestServer::builder()
        .auth("CLIDOGK", "CLIDOGS")
        .build()
        .await;
    let endpoint = server.endpoint();

    // 1. Export current config.
    let exported = {
        let admin = common::admin_http_client(&endpoint).await;
        admin
            .get(format!("{}/_/api/admin/config/export", endpoint))
            .send()
            .await
            .unwrap()
            .text()
            .await
            .unwrap()
    };
    // 2. Patch `storage.buckets` to add a public-prefixed entry. The
    //    exported doc is Phase 3+ sectioned shape, so buckets live
    //    under `storage:`. Mixing sectioned + flat at the root is now
    //    a hard error (was silent merge in earlier drafts).
    let mut doc: serde_yaml::Value = serde_yaml::from_str(&exported).unwrap();
    let root = doc.as_mapping_mut().unwrap();
    let storage = root
        .entry(serde_yaml::Value::String("storage".into()))
        .or_insert_with(|| serde_yaml::Value::Mapping(serde_yaml::Mapping::new()));
    let storage_map = storage.as_mapping_mut().expect("storage must be a mapping");
    let buckets = storage_map
        .entry(serde_yaml::Value::String("buckets".into()))
        .or_insert_with(|| serde_yaml::Value::Mapping(serde_yaml::Mapping::new()));
    let buckets_map = buckets.as_mapping_mut().expect("buckets must be a mapping");
    let mut policy = serde_yaml::Mapping::new();
    policy.insert(
        serde_yaml::Value::String("public_prefixes".into()),
        serde_yaml::Value::Sequence(vec![serde_yaml::Value::String("open/".into())]),
    );
    buckets_map.insert(
        serde_yaml::Value::String("dogfood-bucket".into()),
        serde_yaml::Value::Mapping(policy),
    );
    let patched = serde_yaml::to_string(&doc).unwrap();

    let yaml_path = tempfile::NamedTempFile::new().unwrap();
    std::fs::write(yaml_path.path(), patched).unwrap();

    let apply = |confirm: &[&str]| {
        common::proxy_binary()
            .current_dir(std::env::temp_dir())
            .args([
                "config",
                "apply",
                yaml_path.path().to_str().unwrap(),
                "--server",
                &endpoint,
            ])
            .args(confirm)
            .env("DGP_BOOTSTRAP_PASSWORD", TEST_PASSWORD)
            .output()
            .unwrap()
    };
    // A new public prefix needs the token that the refusal prints.
    let refused = apply(&[]);
    let stderr = String::from_utf8_lossy(&refused.stderr).to_string();
    assert_ne!(refused.status.code(), Some(0), "{stderr}");
    let token = stderr
        .split("--confirm-open-access ")
        .nth(1)
        .and_then(|rest| rest.split_whitespace().next())
        .unwrap_or_else(|| panic!("no token in: {stderr}"))
        .to_string();
    let apply = apply(&["--confirm-open-access", &token]);
    assert_eq!(
        apply.status.code(),
        Some(0),
        "apply failed: {}",
        String::from_utf8_lossy(&apply.stderr)
    );

    // 3. Trace an anonymous GET on the public path. Must now be
    //    `allow-anonymous` with the synthesised block matched.
    let trace = common::proxy_binary()
        .current_dir(std::env::temp_dir())
        .args([
            "admission",
            "trace",
            "--method",
            "GET",
            "--path",
            "/dogfood-bucket/open/file.zip",
            "--server",
            &endpoint,
        ])
        .env("DGP_BOOTSTRAP_PASSWORD", TEST_PASSWORD)
        .output()
        .unwrap();
    assert_eq!(trace.status.code(), Some(0));
    let body: serde_json::Value = serde_json::from_str(&String::from_utf8_lossy(&trace.stdout))
        .expect("trace stdout must be JSON");
    assert_eq!(body["admission"]["decision"], "allow-anonymous");
    assert_eq!(body["admission"]["matched"], "public-prefix:dogfood-bucket");
}

/// The `s3` command family was removed. Any form of it is a usage error
/// (exit 2) that names the replacement, and it sends no request.
#[test]
fn test_the_removed_s3_commands_name_aws_s3() {
    for args in [
        vec!["s3", "ls", "s3://releases/"],
        vec![
            "s3",
            "cp",
            "app.zip",
            "s3://releases/app.zip",
            "--endpoint-url",
            "http://x",
        ],
        vec!["s3", "get-bucket-acl", "s3://releases"],
        vec!["s3"],
    ] {
        let out = common::proxy_binary()
            .args(&args)
            .current_dir(std::env::temp_dir())
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(2), "{args:?}: {stderr}");
        assert!(
            stderr.contains("were removed") && stderr.contains("aws s3"),
            "{args:?}: {stderr}"
        );
    }
}

/// A disk monitor setting that is not taken as written is a named warning
/// of `config lint` (the exit code stays 0: the file is valid): a size with a
/// unit, a percent out of range and a ceiling below the one of a higher level.
/// A clean environment prints no such warning.
#[tokio::test]
async fn test_config_lint_warns_for_disk_monitor_settings_it_does_not_take_as_written() {
    let yaml_path = tempfile::NamedTempFile::new().unwrap();
    std::fs::write(
        yaml_path.path(),
        "storage:\n  filesystem: /tmp/dgp-cli-disk-lint\n",
    )
    .unwrap();
    let path = yaml_path.path().to_str().unwrap();
    let lint = |env: &[(&str, &str)]| {
        let mut cmd = common::proxy_binary();
        cmd.current_dir(std::env::temp_dir())
            .args(["config", "lint", path])
            .env("DGP_BOOTSTRAP_PASSWORD", TEST_PASSWORD);
        for (k, v) in env {
            cmd.env(k, v);
        }
        let output = cmd.output().unwrap();
        (
            output.status.code(),
            format!(
                "{}{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            ),
        )
    };
    let (code, all) = lint(&[
        ("DGP_DISK_CRITICAL_MAX_BYTES", "10GiB"),
        ("DGP_DISK_HIGH_PERCENT", "90"),
        ("DGP_DISK_LOW_MAX_BYTES", "1"),
    ]);
    assert_eq!(code, Some(0), "{all}");
    for needle in [
        "DGP_DISK_CRITICAL_MAX_BYTES=\"10GiB\" is not a whole number",
        "DGP_DISK_HIGH_PERCENT=90 is outside 1 to 50",
        "DGP_DISK_LOW_MAX_BYTES (1) is below DGP_DISK_HIGH_MAX_BYTES",
    ] {
        assert!(all.contains(needle), "`{needle}` missing from: {all}");
    }
    let (code, all) = lint(&[]);
    assert_eq!(code, Some(0), "{all}");
    assert!(
        !all.contains("DGP_DISK_"),
        "a clean environment warns: {all}"
    );
}
