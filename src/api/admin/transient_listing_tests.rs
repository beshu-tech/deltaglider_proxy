// SPDX-License-Identifier: BUSL-1.1

//! No admin listing shows a `__dgmigrate_*` staging route: one table over every listing.

use super::config::{get_config, get_section};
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
