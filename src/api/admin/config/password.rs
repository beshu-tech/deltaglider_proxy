// SPDX-License-Identifier: BUSL-1.1

//! Password-change and config-database recovery handlers.
//!
//! The bootstrap password hash verifies admin-GUI logins and signs session
//! cookies. It is NOT the SQLCipher key of the IAM database (that is
//! `DGP_CONFIG_DB_KEY` or the key file, see `config_db::key`), so a password
//! change never touches the database. Recovery tries a candidate key against a
//! parked config DB.

use crate::api::admin::extract::AdminJson;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::IntoResponse;
use axum::Json;
use serde::{Deserialize, Serialize};
use std::sync::Arc;

use super::super::{audit_log, validate_password, AdminState};

#[derive(Deserialize)]
pub struct PasswordChangeRequest {
    current_password: String,
    new_password: String,
}

#[derive(Serialize)]
pub struct PasswordChangeResponse {
    ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
}

/// Build a `PasswordChangeResponse` error response in one line.
fn password_err(status: StatusCode, msg: impl Into<String>) -> axum::response::Response {
    (
        status,
        Json(PasswordChangeResponse {
            ok: false,
            error: Some(msg.into()),
        }),
    )
        .into_response()
}

#[cfg(test)]
use crate::config::tuning::env_pinned_hash_var;

/// Proof that a caller may install a new bootstrap hash: it proved the
/// current password, or it holds a live session that logged in with the
/// bootstrap password. The field is private to this module, and so are the
/// constructors: only [`Self::of_request`] and [`Self::prove_current_password`]
/// make one, and [`install_bootstrap_hash`] needs one.
pub(crate) struct BootstrapAuthority(());

impl BootstrapAuthority {
    /// Runs `bcrypt::verify` of `candidate` against the live hash itself:
    /// `Some` when it matches. It takes the caller's rate-limit guard, so a
    /// password oracle without a lockout does not compile (a source guard
    /// checks the same for every `bcrypt::verify`).
    pub(crate) fn prove_current_password(
        _guard: &crate::rate_limiter::RateLimitGuard<'_>,
        current_hash: &str,
        candidate: &str,
    ) -> Result<Option<Self>, bcrypt::BcryptError> {
        bcrypt::verify(candidate, current_hash).map(|ok| ok.then_some(Self(())))
    }

    /// Pure: `Some` for a session that logged in with the bootstrap password.
    fn from_session_method(method: Option<&crate::session::AuthMethod>) -> Option<Self> {
        matches!(method, Some(crate::session::AuthMethod::Bootstrap)).then_some(Self(()))
    }

    /// The authority of the admin session that sent `headers`.
    pub(crate) fn of_request(
        state: &AdminState,
        headers: &HeaderMap,
        client_ip: Option<std::net::IpAddr>,
    ) -> Option<Self> {
        let token = super::super::auth::extract_session_token(&state.sessions, headers)?;
        let method = state.sessions.admin_gui_auth_method(&token, client_ip);
        Self::from_session_method(method.as_ref())
    }
}

/// Make `hash` the bootstrap hash: the state file first (the next boot
/// reads it), then the in-memory login verifier and the config. Shared by
/// the password change and the backup restore, and only with a
/// [`BootstrapAuthority`].
///
/// THE place where a hash is installed, so THE place where the sessions of
/// the old password end: every bootstrap session except the one in
/// `headers` (the caller that makes the change stays signed in). Returns
/// the hash it replaced and how many sessions ended. A failed write ends nothing.
pub(crate) async fn install_bootstrap_hash(
    state: &AdminState,
    hash: &str,
    headers: &HeaderMap,
    _authority: &BootstrapAuthority,
) -> std::io::Result<(String, usize)> {
    let state_file = std::path::Path::new(".deltaglider_bootstrap_hash");
    crate::config::write_bootstrap_hash_file(state_file, hash)?;
    let replaced = std::mem::replace(&mut *state.password_hash.write(), hash.to_string());
    state.config.write().await.bootstrap_password_hash = Some(hash.to_string());
    let keep = super::super::auth::extract_session_token(&state.sessions, headers);
    Ok((
        replaced,
        state.sessions.revoke_bootstrap_except(keep.as_deref()),
    ))
}

/// PUT /api/admin/password — change bootstrap password.
///
/// Verify the current password, persist the new hash to the state file, and
/// only then swap the in-memory hash. The IAM database is not involved: its
/// key does not depend on the password.
pub async fn change_password(
    State(state): State<Arc<AdminState>>,
    crate::api::admin::extract::PeerInfo(connect_info): crate::api::admin::extract::PeerInfo,
    headers: HeaderMap,
    AdminJson(body): AdminJson<PasswordChangeRequest>,
) -> impl IntoResponse {
    if let Some(var) = state.s3_state.engine.load().tuning().bootstrap_hash_env {
        return password_err(
            StatusCode::CONFLICT,
            format!(
                "{var} is set, and it sets the bootstrap password hash at every start, \
                 so a change here would be lost at the next start. To change the \
                 password: run `deltaglider_proxy --set-bootstrap-password` (it reads \
                 the new password from stdin and prints its hash), set {var} to the new \
                 hash on every instance, and restart. The IAM database is not affected: \
                 its key does not depend on the bootstrap password."
            ),
        );
    }
    // This endpoint checks the bootstrap password, so it is a password
    // oracle like login: same per-IP and per-account lockout ("bootstrap"
    // is shared with login, so the two cannot be alternated to double the
    // budget).
    let guard = match crate::rate_limiter::RateLimitGuard::enter_with_account(
        &state.rate_limiter,
        &headers,
        connect_info.as_ref().map(|ci| ci.0.ip()),
        "bootstrap",
        true,
        "admin",
    )
    .await
    {
        Ok(g) => g,
        Err(blocked) => return blocked.into_response(),
    };
    let current_hash = state.password_hash.read().clone();
    let proof = match BootstrapAuthority::prove_current_password(
        &guard,
        &current_hash,
        &body.current_password,
    ) {
        Ok(p) => p,
        Err(e) => {
            tracing::error!("bcrypt verify failed (corrupted hash?): {}", e);
            return password_err(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Password hash is corrupted. Delete .deltaglider_bootstrap_hash and restart.",
            );
        }
    };

    let Some(authority) = proof else {
        guard.record_failure();
        tracing::warn!("Failed password change from {}", guard.ip());
        audit_log("change_password_failed", "bootstrap", "", &headers);
        return password_err(StatusCode::FORBIDDEN, "Current password is incorrect");
    };
    guard.record_proven();

    // Validate new password quality
    if let Err(msg) = validate_password(&body.new_password) {
        return password_err(StatusCode::BAD_REQUEST, msg.to_string());
    }

    let new_hash = match bcrypt::hash(&body.new_password, bcrypt::DEFAULT_COST) {
        Ok(h) => h,
        Err(e) => {
            return password_err(
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("Hashing failed: {}", e),
            );
        }
    };

    // Installing the hash ends the other sessions; the caller's stays.
    let ended = match install_bootstrap_hash(&state, &new_hash, &headers, &authority).await {
        Ok((_, n)) => n,
        Err(e) => {
            tracing::error!("Failed to persist new admin hash to disk: {}", e);
            return password_err(
                StatusCode::INTERNAL_SERVER_ERROR,
                format!(
                    "Failed to persist hash file ({}). Password change aborted.",
                    e
                ),
            );
        }
    };
    audit_log(
        "change_password",
        "bootstrap",
        &format!("other_sessions_ended={ended}"),
        &headers,
    );

    (
        StatusCode::OK,
        Json(PasswordChangeResponse {
            ok: true,
            error: None,
        }),
    )
        .into_response()
}

// ============================================================================
// Config DB recovery
// ============================================================================

#[derive(Deserialize)]
pub struct RecoverDbRequest {
    #[serde(default)]
    config_db_key: String,
    /// The name of `config_db_key` before r30: answered with the new name.
    #[serde(default)]
    candidate_password: Option<serde_json::Value>,
}

#[derive(Serialize, Default)]
pub struct RecoverDbResponse {
    success: bool,
    /// The staged key takes effect at the next start.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    restart_required: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
}

/// The answer when the key opens the parked DB but a sync bucket is set.
const RECOVER_DB_SYNC_REFUSAL: &str = "This key opens the preserved config database. \
     config_sync_bucket is set, so the server does not keep the key: set DGP_CONFIG_DB_KEY \
     to this key on this node and restart.";

/// The answer when the live config DB is not the placeholder of the locked start.
const RECOVER_DB_NOT_PLACEHOLDER: &str = "This key opens the preserved config database, but \
     the live config DB can hold data (no park record shows that it is the placeholder that \
     the locked start made with this backup), so the server does not replace it. To use the \
     backup, stop the proxy and move the files by hand, as the server log says.";

/// The answer when the preserved DB has a schema that this release does not open.
const RECOVER_DB_SCHEMA_REFUSAL: &str = "This key opens the preserved config database, but \
     this release cannot read it: its schema is not one this release opens, or its IAM rows \
     do not count. Start the release that wrote it.";

/// POST /api/admin/recover-db — try a candidate key against the parked config DB.
///
/// Only available when `config_db_mismatch` is true. The candidate is a config
/// DB key (an earlier `DGP_CONFIG_DB_KEY` or key-file value). A key that opens
/// `.db.bak` is staged in `<db>.recovery-key`; the next boot promotes the
/// parked DB with it (`config_db::recovery::decide_recovery`). With a sync bucket set,
/// nothing is staged and the answer is 409.
pub async fn recover_db(
    State(state): State<Arc<AdminState>>,
    crate::api::admin::extract::PeerInfo(connect_info): crate::api::admin::extract::PeerInfo,
    headers: HeaderMap,
    AdminJson(body): AdminJson<RecoverDbRequest>,
) -> impl IntoResponse {
    if body.candidate_password.is_some() {
        return (
            StatusCode::BAD_REQUEST,
            Json(RecoverDbResponse {
                error: Some(
                    "The field \"candidate_password\" is renamed: send the key as \"config_db_key\"."
                        .into(),
                ),
                ..Default::default()
            }),
        )
            .into_response();
    }
    if !state.config_db_mismatch {
        return (
            StatusCode::NOT_FOUND,
            Json(RecoverDbResponse {
                error: Some("No config DB mismatch detected".into()),
                ..Default::default()
            }),
        )
            .into_response();
    }

    // Brute-force protection. Unlike the previous hand-rolled pattern (which
    // *skipped* rate limiting when no client IP was extractable), the guard
    // always rate-limits — unextractable IPs share a single UNSPECIFIED
    // bucket. This is an intentional behavior improvement: recover_db is a
    // brute-force-sensitive endpoint, and "no proxy headers → no rate
    // limiting" used to leave deployments without a reverse proxy exposed.
    // Per-IP + per-account: recover_db tests candidate keys of the
    // config DB. A distributed attack against the same proxy's recovery
    // flow could otherwise burn through the per-IP budget across a
    // botnet — the "bootstrap" subject ties this back to the single
    // account.
    let guard = match crate::rate_limiter::RateLimitGuard::enter_with_account(
        &state.rate_limiter,
        &headers,
        connect_info.as_ref().map(|ci| ci.0.ip()),
        "bootstrap",
        true,
        "recover_db",
    )
    .await
    {
        Ok(g) => g,
        Err(blocked) => return blocked.into_response(),
    };

    let candidate = body.config_db_key.trim().to_string();
    if candidate.is_empty() {
        guard.record_failure();
        return (
            StatusCode::BAD_REQUEST,
            Json(RecoverDbResponse {
                error: Some("Provide a config DB key.".into()),
                ..Default::default()
            }),
        )
            .into_response();
    }

    // Try local .db.bak first
    let db_file = crate::config_db::config_db_path();
    let bak_path = db_file.with_extension("db.bak");
    // The S3 copy goes to a fresh temp file next to the DB (SEC F-05):
    // created exclusively with mode 0600, so a planted symlink or another
    // local user cannot catch the write, and removed when it drops, on
    // every path out of this handler.
    let mut recovery_temp: Option<tempfile::NamedTempFile> = None;
    let try_path = if bak_path.exists() {
        Some(bak_path)
    } else {
        // Try S3 fallback if config_sync is enabled
        if let Some(ref sync) = state.config_sync {
            match sync.download_raw().await {
                Ok(data) => match write_recovery_temp(&db_file, &data) {
                    Ok(tmp) => {
                        let path = tmp.path().to_path_buf();
                        recovery_temp = Some(tmp);
                        Some(path)
                    }
                    Err(e) => {
                        tracing::warn!("Failed to write recovery temp file: {}", e);
                        None
                    }
                },
                Err(e) => {
                    tracing::warn!("Failed to download config DB from S3 for recovery: {}", e);
                    None
                }
            }
        } else {
            None
        }
    };

    let Some(db_path) = try_path else {
        return (
            StatusCode::NOT_FOUND,
            Json(RecoverDbResponse {
                error: Some(
                    "No config database found to recover (no .bak file and no S3 copy)".into(),
                ),
                ..Default::default()
            }),
        )
            .into_response();
    };

    // Read-only probe: the parked DB is never migrated or re-encrypted here.
    let matched = crate::config_db::probe_key(&db_path, &candidate).unwrap_or(false);
    let backup = crate::config_db::recovery::probe_backup(
        &db_path,
        &crate::config_db::ConfigDbKeys::primary_only(&candidate),
    );

    // The recovery temp file (from the S3 download) goes now, whatever
    // the outcome.
    let from_backup = recovery_temp.is_none();
    drop(recovery_temp);

    let sync_set = state.config_sync.is_some()
        || state
            .config
            .read()
            .await
            .config_sync_bucket
            .as_deref()
            .is_some_and(|b| !b.trim().is_empty());

    // THE rule of the next start: stage only a key that makes it promote.
    use crate::config_db::recovery::{decide_recovery, same_park, LiveDb, Recovery};
    let live = match &state.config_db {
        Some(db) => {
            let db = db.lock().await;
            if db.is_placeholder().unwrap_or(false) {
                LiveDb::Placeholder
            } else {
                LiveDb::Real {
                    iam_rows: db.iam_row_count().unwrap_or(usize::MAX),
                }
            }
        }
        None => LiveDb::NoKeyOpens,
    };
    let same = same_park(&db_file);
    let refusal = if sync_set || !from_backup {
        Some(RECOVER_DB_SYNC_REFUSAL)
    } else if !same {
        Some(RECOVER_DB_NOT_PLACEHOLDER)
    } else if decide_recovery(live, backup, same) != Recovery::Promote {
        Some(RECOVER_DB_SCHEMA_REFUSAL)
    } else {
        None
    };

    match (matched, refusal) {
        (true, Some(why)) => {
            guard.record_proven();
            audit_log("recover_db_refused", "admin", "", &headers);
            (
                StatusCode::CONFLICT,
                [(
                    "cache-control",
                    "no-store, no-cache, must-revalidate, private",
                )],
                Json(RecoverDbResponse {
                    error: Some(why.into()),
                    ..Default::default()
                }),
            )
                .into_response()
        }
        (true, None) => {
            guard.record_proven();
            // Success only when the staged key is on disk and opens the backup.
            if let Err(e) = stage_and_verify(&guard, &db_file, &db_path, &candidate) {
                tracing::error!("recover-db: could not stage the recovery key: {e}");
                // A key that failed the check must not reach the next start.
                if let Err(e) = crate::config_db::key::remove_staged_recovery_key(&db_file) {
                    tracing::error!("recover-db: could not remove the staged key: {e}");
                }
                return (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Json(RecoverDbResponse {
                        error: Some(
                            "The key opens the preserved database, but the server could not \
                             keep it. See the server log."
                                .into(),
                        ),
                        ..Default::default()
                    }),
                )
                    .into_response();
            }
            audit_log("recover_db_success", "admin", "", &headers);
            // `no-store` keeps intermediaries and the browser's bfcache from
            // retaining the answer.
            (
                StatusCode::OK,
                [
                    (
                        "cache-control",
                        "no-store, no-cache, must-revalidate, private",
                    ),
                    ("pragma", "no-cache"),
                ],
                Json(RecoverDbResponse {
                    success: true,
                    restart_required: true,
                    error: None,
                }),
            )
                .into_response()
        }
        (false, _) => {
            guard.record_failure();
            (
                StatusCode::UNAUTHORIZED,
                Json(RecoverDbResponse {
                    error: Some("The key does not open the encrypted database".into()),
                    ..Default::default()
                }),
            )
                .into_response()
        }
    }
}

/// Stage `key` for the next boot, then read it back and probe `bak` with it.
/// The caller entered `_attempt` before its own probe.
fn stage_and_verify(
    _attempt: &crate::rate_limiter::RateLimitGuard<'_>,
    db_file: &std::path::Path,
    bak: &std::path::Path,
    key: &str,
) -> Result<(), String> {
    use crate::config_db::key::{read_staged_recovery_key, stage_recovery_key};
    stage_recovery_key(db_file, key).map_err(|e| e.to_string())?;
    let staged = read_staged_recovery_key(db_file).ok_or("the staged key does not read back")?;
    match crate::config_db::probe_key(bak, staged.expose()) {
        Ok(true) => Ok(()),
        Ok(false) => Err("the staged key does not open the backup".into()),
        Err(e) => Err(e.to_string()),
    }
}

/// Write `data` (a downloaded config DB) to a new temp file in the
/// directory of `db_file`: exclusive create, mode 0600, removed on drop.
fn write_recovery_temp(
    db_file: &std::path::Path,
    data: &[u8],
) -> std::io::Result<tempfile::NamedTempFile> {
    use std::io::Write;
    let dir = match db_file.parent() {
        Some(p) if !p.as_os_str().is_empty() => p,
        _ => std::path::Path::new("."),
    };
    let mut tmp = tempfile::Builder::new()
        .prefix(".dgp-recovery-")
        .suffix(".db")
        .tempfile_in(dir)?;
    tmp.write_all(data)?;
    tmp.flush()?;
    Ok(tmp)
}

#[cfg(test)]
mod tests {
    use super::BootstrapAuthority;
    use crate::session::AuthMethod;

    /// Only a session that logged in with the bootstrap password holds the
    /// authority; no other kind of admin session does.
    #[test]
    fn only_a_bootstrap_session_is_an_authority() {
        assert!(BootstrapAuthority::from_session_method(Some(&AuthMethod::Bootstrap)).is_some());
        let login_as = AuthMethod::IamLoginAs {
            user: crate::iam::user_ref::KeyedRef::for_tests("AKADMIN"),
        };
        for other in [Some(&login_as), Some(&AuthMethod::OpenLift), None] {
            assert!(BootstrapAuthority::from_session_method(other).is_none());
        }
    }

    /// SEC F-05: the recovery copy is a private temp file next to the DB,
    /// and it is gone when its handle drops.
    #[test]
    fn the_recovery_copy_is_private_and_removed_on_drop() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("deltaglider_config.db");
        let tmp = super::write_recovery_temp(&db, b"cipher").unwrap();
        let path = tmp.path().to_path_buf();
        assert_eq!(path.parent(), Some(dir.path()));
        assert_eq!(std::fs::read(&path).unwrap(), b"cipher");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o077, 0, "readable by others: {mode:o}");
        }
        drop(tmp);
        assert!(!path.exists());
        let src = crate::source_scan::prod_text(include_str!("password.rs"));
        assert!(!src.contains(concat!("with_extension(\"db.", "recovery\")")));
    }

    /// S8: the password handler never re-encrypts the config DB (its key does
    /// not depend on the password). Source guard, so a revert is caught.
    #[test]
    fn password_change_never_rekeys_the_config_db() {
        let handler = crate::source_scan::prod_text(include_str!("password.rs"));
        assert!(
            !handler.contains(concat!(".re", "key(")),
            "password.rs calls rekey"
        );
    }

    /// Only `install_bootstrap_hash` writes the live bootstrap hash (state
    /// file and login verifier) while the server runs, so only it must end
    /// the sessions of the old password, and it does so inside its own body.
    /// The two other writers run before any session exists: the boot's first
    /// hash and the offline `--set-bootstrap-password` command. A new writer
    /// anywhere in `src/` fails here.
    #[test]
    fn only_install_bootstrap_hash_writes_the_live_hash() {
        crate::source_scan::subject::require_defined(
            "only_install_bootstrap_hash_writes_the_live_hash",
            &[
                "ensure_bootstrap_password_hash",
                "install_bootstrap_hash",
                "revoke_bootstrap_except",
            ],
        );
        const BOOT: [(&str, &str); 2] = [
            ("src/config/mod.rs", "ensure_bootstrap_password_hash"),
            ("src/main.rs", "main"),
        ];
        let mut writers = Vec::new();
        for (rel, text) in crate::source_scan::prod_sources("src") {
            let prod = crate::source_scan::prod_mask(&text);
            for (at, line) in text.lines().enumerate() {
                if !prod[at] || line.trim_start().starts_with("//") {
                    continue;
                }
                let writes = line.contains(concat!("write_bootstrap_", "hash_file("))
                    && !line.contains("pub fn ")
                    || line.contains(concat!("password_hash", ".write()"));
                if writes {
                    writers.push((rel.clone(), crate::source_scan::enclosing_fn(&text, at).0));
                }
            }
        }
        writers.retain(|(f, func)| !BOOT.iter().any(|(bf, bfn)| bf == f && bfn == func));
        let own = "src/api/admin/config/password.rs".to_string();
        assert_eq!(
            writers,
            vec![
                (own.clone(), "install_bootstrap_hash".to_string()),
                (own, "install_bootstrap_hash".to_string()),
            ],
            "a writer of the bootstrap hash outside install_bootstrap_hash skips the session rule"
        );
        let body =
            crate::source_scan::fn_body(include_str!("password.rs"), "install_bootstrap_hash");
        assert!(
            body.contains("revoke_bootstrap_except"),
            "install_bootstrap_hash must end the other bootstrap sessions itself"
        );
    }

    #[test]
    fn env_pinned_hash_blocks_password_change() {
        use super::env_pinned_hash_var as f;
        assert_eq!(f(|_| None), None);
        assert_eq!(
            f(|n| (n == "DGP_BOOTSTRAP_PASSWORD_HASH").then(|| " ".into())),
            None
        );
        assert_eq!(
            f(|n| (n == "DGP_BOOTSTRAP_PASSWORD_HASH").then(|| "$2b$x".into())),
            Some("DGP_BOOTSTRAP_PASSWORD_HASH")
        );
        let old_alias = format!("{}_ADMIN_PASSWORD_HASH", "DGP");
        assert_eq!(
            f(|n| (n == old_alias).then(|| "$2b$x".into())),
            None,
            "the old alias is not read"
        );
    }
}
