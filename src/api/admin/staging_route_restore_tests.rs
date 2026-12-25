// SPDX-License-Identifier: BUSL-1.1

//! A backup or YAML export restores and applies whatever staging routes it holds:
//! the live routes of a running migrate job stay, the file's copies are ignored.

use super::config::{apply_config_doc, export_config, ConfigDocumentRequest};
use super::extract::{AdminJson, AdminQuery, PeerInfo};
use super::{export_backup, import_backup, AdminState};
use axum::extract::State;
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::IntoResponse;
use std::sync::Arc;

const LIVE: &str = "__dgmigrate_real_0";
const STALE: &str = "__dgmigrate_gone_0";

/// A state with the bucket `real`, its config file in `dir`, and, when `job`, the
/// live staging route of a migrate job of `real` (compression on).
async fn state(dir: &std::path::Path, job: bool) -> Arc<AdminState> {
    std::fs::write(dir.join(".dg-root"), b"").unwrap();
    let mut state = AdminState::for_tests(dir).await;
    let st = Arc::get_mut(&mut state).unwrap();
    st.config_file_path = Some(dir.join("config.yaml").display().to_string());
    st.config_db = Some(Arc::new(tokio::sync::Mutex::new(
        crate::config_db::ConfigDb::in_memory("test-pass").unwrap(),
    )));
    {
        let mut cfg = state.config.write().await;
        let default = cfg.default_backend_name();
        cfg.authentication = Some("none".into());
        cfg.buckets.entry("real".into()).or_default().backend = Some(default.clone());
        if job {
            cfg.buckets.insert(LIVE.into(), route(&default, false));
        }
    }
    state
}

fn route(backend: &str, compression_off: bool) -> crate::bucket_policy::BucketPolicyConfig {
    crate::bucket_policy::BucketPolicyConfig {
        backend: Some(backend.into()),
        alias: Some("real".into()),
        compression: Some(!compression_off),
        ..Default::default()
    }
}

async fn routes(state: &AdminState) -> Vec<(String, crate::bucket_policy::BucketPolicyConfig)> {
    let cfg = state.config.read().await;
    cfg.buckets
        .iter()
        .filter(|(n, _)| crate::maintenance::migrate::is_transient_route(n))
        .map(|(n, p)| (n.clone(), p.clone()))
        .collect()
}

async fn body(resp: axum::response::Response) -> Vec<u8> {
    axum::body::to_bytes(resp.into_body(), 1 << 22)
        .await
        .unwrap()
        .to_vec()
}

/// `yaml` with the staging routes `add` (name, compression off) in `storage.buckets`.
fn with_routes(yaml: &str, backend: &str, add: &[(&str, bool)]) -> String {
    let mut doc: serde_yaml::Value = serde_yaml::from_str(yaml).unwrap();
    let buckets = doc["storage"]["buckets"].as_mapping_mut().unwrap();
    for (name, off) in add {
        buckets.insert(
            (*name).into(),
            serde_yaml::to_value(route(backend, *off)).unwrap(),
        );
    }
    serde_yaml::to_string(&doc).unwrap()
}

/// A backup zip of `state` whose config.yaml also holds `add`: a backup taken
/// while those jobs ran, by a release that wrote the routes (manifest kept valid).
async fn backup_with_routes(state: &Arc<AdminState>, add: &[(&str, bool)]) -> Vec<u8> {
    use sha2::Digest;
    let query = serde_json::from_value(serde_json::json!({ "format": "zip" })).unwrap();
    let resp = export_backup(State(state.clone()), AdminQuery(query), HeaderMap::new())
        .await
        .unwrap();
    let zip = body(resp).await;
    let mut archive = zip::ZipArchive::new(std::io::Cursor::new(zip)).unwrap();
    let mut files = Vec::new();
    for i in 0..archive.len() {
        let mut f = archive.by_index(i).unwrap();
        let mut bytes = Vec::new();
        std::io::Read::read_to_end(&mut f, &mut bytes).unwrap();
        files.push((f.name().unwrap().to_string(), bytes));
    }
    let backend = state.config.read().await.default_backend_name();
    let config = files.iter_mut().find(|(n, _)| n == "config.yaml").unwrap();
    assert!(!String::from_utf8_lossy(&config.1).contains("__dgmigrate_"));
    config.1 = with_routes(std::str::from_utf8(&config.1).unwrap(), &backend, add).into_bytes();
    let (len, sha) = (config.1.len(), hex::encode(sha2::Sha256::digest(&config.1)));
    let manifest = files
        .iter_mut()
        .find(|(n, _)| n == "manifest.json")
        .unwrap();
    let mut m: serde_json::Value = serde_json::from_slice(&manifest.1).unwrap();
    for entry in m["files"].as_array_mut().unwrap() {
        if entry["name"] == "config.yaml" {
            entry["bytes"] = len.into();
            entry["sha256"] = sha.clone().into();
        }
    }
    manifest.1 = serde_json::to_vec_pretty(&m).unwrap();
    let mut out = Vec::new();
    {
        let mut w = zip::ZipWriter::new(std::io::Cursor::new(&mut out));
        for (name, bytes) in &files {
            w.start_file(name.as_str(), zip::write::SimpleFileOptions::default())
                .unwrap();
            std::io::Write::write_all(&mut w, bytes).unwrap();
        }
        w.finish().unwrap();
    }
    out
}

/// Restore `zip` with `mode`: the status and the JSON answer.
async fn restore(
    state: &Arc<AdminState>,
    zip: Vec<u8>,
    mode: &str,
) -> (StatusCode, serde_json::Value) {
    let query = serde_json::from_value(serde_json::json!({ "mode": mode })).unwrap();
    let mut headers = HeaderMap::new();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/zip"),
    );
    let resp = import_backup(
        State(state.clone()),
        PeerInfo(None),
        AdminQuery(query),
        headers,
        zip.into(),
    )
    .await
    .into_response();
    let status = resp.status();
    (status, serde_json::from_slice(&body(resp).await).unwrap())
}

/// An export taken while a job runs holds no staging route; applied while the job
/// still runs, the live route stays as the job made it.
#[tokio::test]
async fn an_export_applied_while_a_job_runs_keeps_its_staging_route() {
    let dir = tempfile::tempdir().unwrap();
    let state = state(dir.path(), true).await;
    let live = routes(&state).await;
    let query = serde_json::from_value(serde_json::json!({ "section": null })).unwrap();
    let resp = export_config(State(state.clone()), AdminQuery(query))
        .await
        .unwrap();
    let yaml = String::from_utf8(body(resp).await).unwrap();
    assert!(!yaml.contains("__dgmigrate_"), "{yaml}");
    let resp = apply_config_doc(
        State(state.clone()),
        HeaderMap::new(),
        AdminJson(ConfigDocumentRequest { yaml }),
    )
    .await
    .into_response();
    let status = resp.status();
    let v: serde_json::Value = serde_json::from_slice(&body(resp).await).unwrap();
    assert_eq!(status, StatusCode::OK, "{v}");
    assert_eq!(routes(&state).await, live);
    assert!(!v.to_string().contains("__dgmigrate_"), "{v}");
}

/// A backup that holds a stale route of another job and an older copy of the live
/// route restores while the job runs: the stale route is dropped with a plain
/// warning, the live route stays as the job made it.
#[tokio::test]
async fn a_backup_with_a_stale_route_restores_while_a_job_runs() {
    let dir = tempfile::tempdir().unwrap();
    let state = state(dir.path(), true).await;
    let live = routes(&state).await;
    let zip = backup_with_routes(&state, &[(LIVE, true), (STALE, false)]).await;
    for mode in ["config-only", "preserve-bootstrap"] {
        let (status, v) = restore(&state, zip.clone(), mode).await;
        assert_eq!(status, StatusCode::OK, "{mode}: {v}");
        assert_eq!(routes(&state).await, live, "{mode}");
        let warnings = v["warnings"].to_string();
        assert!(
            warnings.contains(STALE) && warnings.contains("not running"),
            "{mode}: {v}"
        );
        assert!(
            warnings.contains(LIVE) && warnings.contains("running value stays"),
            "{mode}: {v}"
        );
    }
    let file = std::fs::read_to_string(dir.path().join("config.yaml")).unwrap();
    assert!(file.contains(LIVE) && !file.contains(STALE), "{file}");
}

/// A backup taken while a job ran restores after the job ended: its route is not applied.
#[tokio::test]
async fn a_backup_taken_during_a_job_restores_after_the_job_ended() {
    let dir = tempfile::tempdir().unwrap();
    let state = state(dir.path(), false).await;
    let zip = backup_with_routes(&state, &[(LIVE, false)]).await;
    for mode in ["config-only", "preserve-bootstrap"] {
        let (status, v) = restore(&state, zip.clone(), mode).await;
        assert_eq!(status, StatusCode::OK, "{mode}: {v}");
        assert!(routes(&state).await.is_empty(), "{mode}");
        assert!(v["warnings"].to_string().contains(LIVE), "{mode}: {v}");
    }
}
