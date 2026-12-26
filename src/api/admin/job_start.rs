// SPDX-License-Identifier: BUSL-1.1

//! `POST /_/api/admin/jobs` `{kind, params}`: THE start of every one-off job.
//!
//! The route sits on the browser-session tier (`require_bulk_session`): a
//! browser user starts the kinds that act as their principal (delete, copy,
//! move), and only an admin GUI session starts the others. [`start_tier`]
//! is that table; a rule kind (replication, lifecycle) has no start here:
//! its runs come from its schedule and from `run-now`.

use std::sync::Arc;

use axum::extract::{Extension, State};
use axum::http::HeaderMap;
use axum::response::{IntoResponse, Response};
use serde::Deserialize;

use super::auth::BulkSession;
use super::extract::{admin_params, AdminJson};
use super::{AdminError, AdminState};
use crate::config_db::job_store::StartedVia;
use crate::jobs::Kind;

/// The largest job start: a copy of 10 000 items, each two keys of up to
/// 1024 bytes, with the JSON around them.
pub const MAX_JOB_START_BODY_BYTES: usize = 24 * 1024 * 1024;

/// The body of a job start.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StartJob {
    /// A job kind (`Kind::as_str`).
    pub kind: String,
    /// The kind's own parameters.
    #[serde(default)]
    pub params: serde_json::Value,
    /// Where a browser job (delete, copy, move) starts: the file browser
    /// sends `file-browser`; absent means `api`.
    #[serde(default)]
    pub via: Option<StartedVia>,
}

/// Who may start a kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StartTier {
    /// An admin GUI session only.
    Admin,
    /// Any browser session: the job acts as the session's principal and is
    /// authorized per object, on every page.
    Browser,
}

/// Pure: who starts `kind` through `POST /jobs`; `None` for a rule kind.
pub const fn start_tier(kind: Kind) -> Option<StartTier> {
    match kind {
        Kind::Replication | Kind::Lifecycle => None,
        Kind::Reencrypt | Kind::Migrate | Kind::Backfill | Kind::Verify | Kind::Scan => {
            Some(StartTier::Admin)
        }
        Kind::Delete | Kind::Copy | Kind::Move => Some(StartTier::Browser),
    }
}

/// POST /_/api/admin/jobs
pub async fn start_job(
    Extension(session): Extension<BulkSession>,
    Extension(owner): Extension<super::auth::SessionOwner>,
    State(state): State<Arc<AdminState>>,
    headers: HeaderMap,
    AdminJson(req): AdminJson<StartJob>,
) -> Result<Response, AdminError> {
    let kind = Kind::parse(&req.kind)
        .ok_or_else(|| AdminError::invalid(format!("unknown job kind '{}'", req.kind)))?;
    let tier = start_tier(kind).ok_or_else(|| {
        AdminError::invalid(format!(
            "a {} rule runs on its schedule or with run-now; it has no start",
            kind.as_str()
        ))
    })?;
    if tier == StartTier::Admin && !matches!(session, BulkSession::AdminGui { .. }) {
        return Err(super::auth::admin_session_required());
    }
    let p = req.params;
    let via = req.via.unwrap_or(StartedVia::Api);
    use super::{maintenance as m, objects as o};
    Ok(match kind {
        Kind::Reencrypt => m::start_reencrypt(&state, &headers, admin_params(p)?)
            .await?
            .into_response(),
        Kind::Backfill => m::start_backfill(&state, &headers, admin_params(p)?)
            .await?
            .into_response(),
        Kind::Migrate => m::start_migrate(&state, &headers, admin_params(p)?)
            .await?
            .into_response(),
        Kind::Verify => super::replication::start_verify(&state, &headers, admin_params(p)?)
            .await?
            .into_response(),
        Kind::Scan => super::bucket_scan::start_scan(&state, &headers, admin_params(p)?)
            .await?
            .into_response(),
        Kind::Delete => {
            o::start_delete_job(&state, &session, &owner, &headers, via, admin_params(p)?)
                .await?
                .into_response()
        }
        Kind::Copy | Kind::Move => o::start_transfer_job(
            &state,
            &session,
            &headers,
            kind == Kind::Move,
            via,
            admin_params(p)?,
        )
        .await?
        .into_response(),
        Kind::Replication | Kind::Lifecycle => unreachable!("start_tier refused it"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::jobs::Action;

    /// A kind that a browser session can start writes traffic; every other kind writes records.
    #[test]
    fn a_browser_kind_audits_as_traffic() {
        for kind in Kind::ALL {
            let browser = start_tier(kind) == Some(StartTier::Browser);
            assert_eq!(kind.audits_as_record(), !browser, "{kind:?}");
        }
    }

    /// The start table against the kinds' capabilities: a rule kind has no
    /// start; every started kind can be cancelled and removed; a browser
    /// kind holds no bucket and takes no lease (it runs as its principal,
    /// in the parallel lane).
    #[test]
    fn the_start_table_follows_the_kind_capabilities() {
        for kind in Kind::ALL {
            let tier = start_tier(kind);
            assert_eq!(tier.is_none(), kind.rule_kind().is_some(), "{kind:?}");
            if tier.is_some() {
                assert!(kind.caps().contains(&Action::Cancel), "{kind:?}");
                assert!(kind.caps().contains(&Action::Delete), "{kind:?}");
            }
            assert_eq!(
                tier == Some(StartTier::Browser),
                tier.is_some() && !kind.holds_bucket() && kind.lease_namespace().is_none(),
                "{kind:?}"
            );
            assert_eq!(
                tier == Some(StartTier::Browser),
                super::super::objects::BULK_KINDS.contains(&kind.as_str()),
                "{kind:?}: BULK_KINDS lists the browser kinds"
            );
        }
    }
}
