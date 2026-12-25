// SPDX-License-Identifier: BUSL-1.1

//! No admin listing or export shows a `__dgmigrate_*` staging route: one table over every listing, one over every export.

use super::config::{export_config, get_config, get_section};
use super::extract::{AdminPath, AdminQuery};
use super::{backends, AdminState};
use axum::extract::State;
use axum::response::IntoResponse;
use std::sync::Arc;

const ROUTE: &str = "__dgmigrate_real_0";

/// A state whose config holds one real bucket policy and the staging route, on a backend that is down.
async fn state_with_route(dir: &std::path::Path) -> Arc<AdminState> {
    std::fs::write(dir.join(".dg-root"), b"").unwrap();
    let state = AdminState::for_tests(dir).await;
    let backend = crate::config::BackendConfig::Filesystem {
        path: dir.to_path_buf(),
    };
    {
        let mut cfg = state.config.write().await;
        let default = cfg.default_backend_name();
        for name in ["real", ROUTE] {
            let policy = cfg.buckets.entry(name.to_string()).or_default();
            policy.backend = Some(default.clone());
        }
        state.s3_state.backend_health.set(
            &default,
            &backend,
            crate::coordination::health::HealthVerdict::Unreachable {
                detail: "down".into(),
            },
        );
    }
    state
}

async fn body_text(resp: axum::response::Response) -> String {
    let bytes = axum::body::to_bytes(resp.into_body(), 1 << 22)
        .await
        .unwrap();
    String::from_utf8_lossy(&bytes).into_owned()
}

#[tokio::test]
async fn no_admin_listing_shows_a_staging_route() {
    let dir = tempfile::tempdir().unwrap();
    let state = state_with_route(dir.path()).await;
    let section = |format: Option<&str>| {
        let state = state.clone();
        let query = serde_json::from_value(serde_json::json!({ "format": format })).unwrap();
        async move {
            get_section(State(state), AdminPath("storage".into()), AdminQuery(query))
                .await
                .into_response()
        }
    };
    let listings = [
        (
            "GET /config",
            get_config(State(state.clone())).await.into_response(),
        ),
        ("GET /config/section/storage", section(None).await),
        (
            "GET /config/section/storage?format=yaml",
            section(Some("yaml")).await,
        ),
        (
            "GET /buckets",
            backends::list_bucket_origins(State(state.clone()))
                .await
                .unwrap()
                .into_response(),
        ),
    ];
    let mut leaks = Vec::new();
    for (what, resp) in listings {
        let text = body_text(resp).await;
        assert!(
            text.contains("real"),
            "{what} lost the real bucket (control): {text}"
        );
        if text.contains(ROUTE) {
            leaks.push(what);
        }
    }
    assert!(
        leaks.is_empty(),
        "these listings show the staging route: {leaks:?}"
    );
}

/// One key per bucket override: the route's must reach no export.
const REAL_KEY: &str = "1111111111111111111111111111111111111111111111111111111111111111";
const ROUTE_KEY: &str = "2222222222222222222222222222222222222222222222222222222222222222";

/// The files of a backup zip, by name.
fn zip_files(bytes: &[u8]) -> Vec<(String, String)> {
    let mut archive = zip::ZipArchive::new(std::io::Cursor::new(bytes)).unwrap();
    (0..archive.len())
        .map(|i| {
            let mut f = archive.by_index(i).unwrap();
            let mut text = String::new();
            std::io::Read::read_to_string(&mut f, &mut text).unwrap();
            (f.name().unwrap().to_string(), text)
        })
        .collect()
}

#[tokio::test]
async fn no_export_holds_a_staging_route() {
    let dir = tempfile::tempdir().unwrap();
    let mut state = state_with_route(dir.path()).await;
    Arc::get_mut(&mut state).unwrap().config_db = Some(Arc::new(tokio::sync::Mutex::new(
        crate::config_db::ConfigDb::in_memory("test-pass").unwrap(),
    )));
    {
        let mut cfg = state.config.write().await;
        for (name, key) in [("real", REAL_KEY), (ROUTE, ROUTE_KEY)] {
            let enc = format!("mode: aes256-gcm-proxy\nkey: \"{key}\"\n");
            cfg.buckets.get_mut(name).unwrap().encryption =
                Some(serde_yaml::from_str(&enc).unwrap());
        }
    }
    let export = |section: Option<&str>| {
        let state = state.clone();
        let query = serde_json::from_value(serde_json::json!({ "section": section })).unwrap();
        async move {
            body_text(
                export_config(State(state), AdminQuery(query))
                    .await
                    .unwrap(),
            )
            .await
        }
    };
    let section = |name: &str, format: Option<&str>| {
        let state = state.clone();
        let name = name.to_string();
        let query = serde_json::from_value(serde_json::json!({ "format": format })).unwrap();
        async move {
            body_text(
                get_section(State(state), AdminPath(name), AdminQuery(query))
                    .await
                    .into_response(),
            )
            .await
        }
    };
    // (what, text, holds the real bucket: the control)
    let mut exports = vec![("GET /config/export".to_string(), export(None).await, true)];
    for name in ["admission", "access", "storage", "advanced"] {
        let storage = name == "storage";
        exports.push((
            format!("GET /config/export?section={name}"),
            export(Some(name)).await,
            storage,
        ));
        exports.push((
            format!("GET /config/section/{name}"),
            section(name, None).await,
            storage,
        ));
        exports.push((
            format!("GET /config/section/{name}?format=yaml"),
            section(name, Some("yaml")).await,
            storage,
        ));
    }
    let query = serde_json::from_value(serde_json::json!({ "format": "zip" })).unwrap();
    let zip = super::export_backup(State(state.clone()), AdminQuery(query), Default::default())
        .await
        .unwrap();
    let bytes = axum::body::to_bytes(zip.into_body(), 1 << 22)
        .await
        .unwrap();
    let files = zip_files(&bytes);
    for name in ["config.yaml", "secrets.json"] {
        let text = files.iter().find(|(n, _)| n == name).unwrap().1.clone();
        exports.push((format!("backup zip {name}"), text, true));
    }
    let secrets = &files.iter().find(|(n, _)| n == "secrets.json").unwrap().1;
    assert!(
        secrets.contains(REAL_KEY),
        "control: secrets.json lost the real key"
    );
    let mut leaks = Vec::new();
    for (what, text, control) in exports {
        if control {
            assert!(
                text.contains("real"),
                "{what} lost the real bucket (control): {text}"
            );
        }
        if text.contains(ROUTE) || text.contains(ROUTE_KEY) {
            leaks.push(what);
        }
    }
    assert!(
        leaks.is_empty(),
        "these exports hold the staging route: {leaks:?}"
    );
}
