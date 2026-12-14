// SPDX-License-Identifier: BUSL-1.1

//! `GET /_/api/admin/objects/search`: the keys of a bucket under a prefix
//! whose name after the prefix holds a text, case ignored (issue #215).
//!
//! Each request examines at most [`MAX_VISIBLE_KEYS`] keys that the caller
//! may see, returns at most [`MAX_MATCHES`] matches and a sealed cursor that
//! the next request resumes from. It stops on hidden keys only where an S3
//! LIST does (`advanced.filtered_list_max_engine_pages` backend requests),
//! and for time (see [`ScanDeadline`]). The scan runs in the request future,
//! so it stops when the client goes away. It sits behind the bulk session
//! and runs the S3 LIST's decision and scan ([`BulkActor::may_list`],
//! `iam::listing::search`): a user finds exactly the keys that its LIST shows.

use std::sync::Arc;
use std::time::Duration;

use axum::extract::{Extension, State};
use axum::Json;
use serde::{Deserialize, Serialize};

use super::auth::BulkSession;
use super::objects::BulkActor;
use super::path_guard::{AdminBucket, AdminObjectPath};
use super::AdminError;
use crate::api::admin::extract::AdminQuery;
use crate::iam::listing::search::{search_keys_for_caller, SearchBudget};
use crate::iam::listing::{ScanDeadline, FILTERED_SCAN_PAGE_KEYS};
use crate::s3_adapter_s3s::{open_search_cursor, seal_search_cursor, SearchBinding};

/// Keys that the caller may see that one request examines.
pub(crate) const MAX_VISIBLE_KEYS: usize = 20_000;
/// No engine page starts after this time in one request.
pub(crate) const MAX_TIME: Duration = Duration::from_secs(2);
/// An engine page still running this long after [`MAX_TIME`] is dropped.
pub(crate) const PAGE_GRACE: Duration = Duration::from_secs(1);
/// A request whose first engine page takes longer fails with 503.
pub(crate) const FIRST_PAGE_MAX: Duration = Duration::from_secs(10);
/// Matches one request returns.
pub(crate) const MAX_MATCHES: usize = 500;
/// The longest search text, in bytes.
const MAX_QUERY_BYTES: usize = 1024;

#[derive(Debug, Deserialize)]
pub struct SearchQuery {
    pub bucket: AdminBucket,
    /// The folder the search covers, subfolders included; empty is the bucket.
    #[serde(default)]
    pub prefix: AdminObjectPath,
    /// The text that the key after `prefix` must hold, case ignored.
    pub q: String,
    /// The `cursor` of the response before.
    #[serde(default)]
    pub cursor: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct SearchMatch {
    pub key: String,
    /// The size the storage lists (for an object stored as a delta, the delta).
    pub size: u64,
    pub last_modified: String,
}

#[derive(Debug, Serialize)]
pub struct SearchResponse {
    pub matches: Vec<SearchMatch>,
    /// Keys you may see that this request examined.
    pub scanned: usize,
    /// Where the next request goes on; `null` when the search is complete.
    pub cursor: Option<String>,
    pub complete: bool,
}

/// THE match rule: the key, minus `prefix`, holds `needle` (already lowered);
/// both sides lowered with Unicode `to_lowercase`.
pub(crate) fn key_matches(prefix: &str, needle: &str, key: &str) -> bool {
    key.strip_prefix(prefix)
        .is_some_and(|rest| rest.to_lowercase().contains(needle))
}

pub async fn search_objects(
    Extension(session): Extension<BulkSession>,
    State(state): State<Arc<crate::api::admin::AdminState>>,
    AdminQuery(q): AdminQuery<SearchQuery>,
) -> Result<Json<SearchResponse>, AdminError> {
    if q.q.is_empty() {
        return Err(AdminError::invalid("q is required"));
    }
    if q.q.len() > MAX_QUERY_BYTES {
        return Err(AdminError::invalid(format!(
            "q is longer than {MAX_QUERY_BYTES} bytes"
        )));
    }
    let bucket = q.bucket.admit(&state)?;
    let actor = BulkActor::for_session(&state, &session)?;
    if !actor.may_list(&bucket, &q.prefix) {
        return Err(AdminError::forbidden(format!(
            "AccessDenied: {} may not list {}/{}",
            actor.label(),
            &*bucket,
            &*q.prefix
        )));
    }
    let binding = SearchBinding {
        bucket: &bucket,
        prefix: &q.prefix,
        query: &q.q,
    };
    let cursor = match q.cursor.as_deref().filter(|c| !c.is_empty()) {
        None => None,
        Some(token) => Some(open_search_cursor(token, binding).ok_or_else(|| {
            AdminError::invalid("the cursor does not belong to this search; start it again")
        })?),
    };
    let needle = q.q.to_lowercase();
    let prefix: &str = &q.prefix;
    let engine = state.s3_state.engine.load();
    let scope = actor.list_scope();
    // The LIST's threshold of hidden keys, on top of the pages of the visible ones.
    let requests = state.config.read().await.filtered_list_max_engine_pages
        + MAX_VISIBLE_KEYS.div_ceil(FILTERED_SCAN_PAGE_KEYS as usize);
    let soft = tokio::time::Instant::now() + MAX_TIME;
    let search = search_keys_for_caller(
        &**engine,
        &bucket,
        prefix,
        scope.as_ref(),
        actor.rules(),
        cursor.as_deref(),
        |key: &str| key_matches(prefix, &needle, key),
        SearchBudget {
            visible: MAX_VISIBLE_KEYS,
            requests,
            matches: MAX_MATCHES,
            deadline: ScanDeadline {
                soft,
                hard: soft + PAGE_GRACE,
            },
        },
    );
    let page = tokio::time::timeout(FIRST_PAGE_MAX, search)
        .await
        .map_err(|_| AdminError::unavailable("the storage answers too slowly; retry the search"))?
        .map_err(|e| AdminError::internal(e.to_string()))?;
    tracing::debug!(
        bucket = %&*bucket,
        requests = page.requests,
        scanned = page.scanned,
        "key search call"
    );
    let cursor = page
        .resume
        .as_deref()
        .map(|position| seal_search_cursor(position, binding));
    Ok(Json(SearchResponse {
        matches: page
            .matches
            .into_iter()
            .map(|(key, meta)| SearchMatch {
                key,
                size: meta.file_size,
                last_modified: meta
                    .created_at
                    .to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
            })
            .collect(),
        scanned: page.scanned,
        complete: cursor.is_none(),
        cursor,
    }))
}

#[cfg(test)]
mod tests {
    use super::key_matches;

    #[test]
    fn the_match_rule_reads_the_key_after_the_prefix_case_ignored() {
        let m = |prefix: &str, q: &str, key: &str| key_matches(prefix, &q.to_lowercase(), key);
        assert!(m("releases/", "LINUX", "releases/v1/app-Linux.tar"));
        assert!(m("", "v1", "releases/v1/a"));
        // The prefix itself never matches: `v1` inside `releases/v1/` is the scope.
        assert!(!m("releases/v1/", "v1", "releases/v1/a.tar"));
        assert!(m("releases/v1/", "v1", "releases/v1/b/v1.tar"));
        assert!(m("", "ÉTÉ", "photos/été.jpg"));
        assert!(m("", "/", "a/b"));
        assert!(
            !m("x/", "a", "y/a"),
            "a key outside the prefix never matches"
        );
    }

    /// The scan runs in the request future (a dropped request stops it) and
    /// reads keys only through the S3 LIST's filter.
    #[test]
    fn the_search_lists_only_through_the_list_filter_and_never_spawns() {
        let src = std::fs::read_to_string("src/api/admin/object_search.rs").unwrap();
        let body = src.split("#[cfg(test)]").next().unwrap();
        for raw in [".list_objects", ".list(", ".list_lite(", "spawn("] {
            assert!(!body.contains(raw), "object_search.rs calls `{raw}`");
        }
        assert!(body.contains("search_keys_for_caller("));
        assert!(body.contains("actor.may_list("));
    }
}
