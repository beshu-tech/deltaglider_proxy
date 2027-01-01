// SPDX-License-Identifier: BUSL-1.1

//! API handlers for external authentication: OAuth flow, provider CRUD, group mapping.

use super::extract::AdminPath;
use crate::api::admin::extract::{AdminJson, AdminQuery};
use axum::{
    extract::State,
    http::{header, HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use crate::config_db::auth_providers::{
    AuthProviderConfig, CreateAuthProviderRequest, CreateMappingRuleRequest, SignInSubject,
    UpdateAuthProviderRequest, UpdateMappingRuleRequest,
};
use crate::config_db::{Unattended, WriteActor};
use crate::iam::external_auth::mapping;
use crate::iam::external_auth::types::ExternalAuthError;
use crate::iam::external_auth::{IssuerId, SignInBlocked};
use crate::iam::keygen;
use crate::rate_limiter;
use crate::session::AuthMethod;

use super::row_version::{
    check_delete, check_if_match, versioned, versioned_provider, ProviderDependants,
    RowPrecondition, VersionedJson,
};
use super::{
    audit_log, audit_log_traffic, trigger_config_sync,
    users::{after_iam_write, rebuild_iam_index},
    AdminError, AdminState, SessionWriter,
};

/// Monotonic external-auth (OAuth/OIDC provider) version counter.
///
/// Mirrors `iam::IAM_VERSION`: incremented inside [`rebuild_external_auth`]
/// AFTER the new `ExternalAuthManager` state is published, so observers
/// polling `ext_auth` of `GET /_/api/admin/versions` see the bump only once the
/// rebuilt provider set is live. Lets integration tests barrier on a
/// provider mutation deterministically instead of `sleep`.
///
/// One counter per process — matches the one-process-per-TestServer model.
static EXT_AUTH_VERSION: AtomicU64 = AtomicU64::new(0);

/// Increment the external-auth version counter and return the new value.
/// Called from `rebuild_external_auth` after the new provider set is live.
pub fn bump_ext_auth_version() -> u64 {
    EXT_AUTH_VERSION.fetch_add(1, Ordering::SeqCst) + 1
}

/// Read the current external-auth version counter.
pub fn current_ext_auth_version() -> u64 {
    EXT_AUTH_VERSION.load(Ordering::SeqCst)
}

// ── OAuth Flow (public endpoints) ──

#[derive(Deserialize)]
pub struct OAuthAuthorizeQuery {
    /// Post-login redirect path (e.g. "/_/admin/users"). Validated and stored server-side.
    next: Option<String>,
}

#[derive(Deserialize)]
pub struct OAuthCallbackQuery {
    code: Option<String>,
    state: Option<String>,
    error: Option<String>,
    error_description: Option<String>,
}

/// Pure validator for the `?next=...` deep-link parameter on the
/// OAuth authorize endpoint.
///
/// Pre-fix this validator only checked `starts_with("/_/")`,
/// `!contains("://")`, `!contains("\\")`. Control bytes (CR, LF,
/// NUL, the rest of 0x00–0x1F, plus space and the high half of
/// 0x7F–0xFF) survived the filter, ended up stored in
/// `PendingAuth.redirect_to`, and crashed the OAuth callback when
/// `Response::builder().header(LOCATION, ...).body(...).unwrap()`
/// rejected them as invalid header bytes (E-P0-1).
///
/// Post-fix every byte must be printable visible ASCII
/// (0x21..=0x7E). Anything else → `None`. Open-redirect protection
/// (`/_/` prefix, no scheme, no backslash) preserved.
pub(crate) fn sanitize_next_param(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if !trimmed.starts_with("/_/") {
        return None;
    }
    if trimmed.contains("://") {
        return None;
    }
    // Single byte scan: reject backslash and anything outside printable
    // visible ASCII (no space — legitimate paths use `%20`; the URL
    // parser has already percent-decoded any encoded bytes by the time
    // we see them, so a literal space here would be an injection
    // attempt). Folding the backslash check into this scan drops the
    // separate `contains("\\")` substring pass.
    if !trimmed
        .bytes()
        .all(|b| b != b'\\' && (0x21..=0x7E).contains(&b))
    {
        return None;
    }
    Some(trimmed.to_string())
}

/// Name of the OAuth-state binding cookie.
const OAUTH_STATE_COOKIE: &str = "dgp_oauth_state";

/// Build the OAuth state-binding cookie. `SameSite=Lax` is required:
/// the IdP→our-proxy redirect is a cross-site GET, and Strict would
/// drop the cookie. `Path` is scoped to the OAuth endpoints so the
/// cookie isn't sent on every admin API call. Short Max-Age (5 min)
/// bounds the flow window.
fn oauth_state_cookie(secure: Option<bool>, state_token: &str, req_headers: &HeaderMap) -> String {
    let secure = if super::auth::secure_cookies_with(secure, Some(req_headers)) {
        "; Secure"
    } else {
        ""
    };
    format!(
        "{}={}; HttpOnly; SameSite=Lax; Path=/_/api/admin/oauth; Max-Age=300{}",
        OAUTH_STATE_COOKIE, state_token, secure
    )
}

/// Build a cookie that clears the OAuth state cookie. Returned on
/// the callback so the binding token doesn't linger past the flow.
fn oauth_state_clear_cookie(secure: Option<bool>, req_headers: &HeaderMap) -> String {
    let secure = if super::auth::secure_cookies_with(secure, Some(req_headers)) {
        "; Secure"
    } else {
        ""
    };
    format!(
        "{}=; HttpOnly; SameSite=Lax; Path=/_/api/admin/oauth; Max-Age=0{}",
        OAUTH_STATE_COOKIE, secure
    )
}

/// Read the OAuth state-binding cookie from the request headers.
/// Pure: no I/O, just `Cookie:` header parsing.
fn extract_oauth_state_cookie(headers: &HeaderMap) -> Option<String> {
    headers
        .get(axum::http::header::COOKIE)?
        .to_str()
        .ok()?
        .split(';')
        .map(|s| s.trim())
        .find_map(|c| c.strip_prefix(&format!("{OAUTH_STATE_COOKIE}=")))
        .map(|v| v.to_string())
}

/// GET /api/admin/oauth/authorize/:provider — initiate OAuth flow.
/// Returns 302 redirect to the provider's authorization endpoint.
/// Accepts optional `?next=/path` for post-login deep linking.
pub async fn oauth_authorize(
    State(state): State<Arc<AdminState>>,
    crate::api::admin::extract::PeerInfo(connect_info): crate::api::admin::extract::PeerInfo,
    AdminPath(provider_name): AdminPath<String>,
    AdminQuery(params): AdminQuery<OAuthAuthorizeQuery>,
    req_headers: HeaderMap,
) -> Response {
    tracing::info!("OAuth authorize request for provider '{}'", provider_name);
    let ext_auth = match &state.external_auth {
        Some(ea) => ea,
        None => return failure_page(SignInFailure::NotSetUp),
    };

    let next_url = params.next.and_then(|n| sanitize_next_param(&n));

    // Rate-limit: the first hit triggers `discover().await` which
    // makes an outbound HTTP fetch — pair this with the SSRF guards
    // and a hostile caller can still drive a flood of outbound
    // requests at any pace. Same bucket as the callback (per-IP).
    let guard = match crate::rate_limiter::RateLimitGuard::enter(
        &state.rate_limiter,
        &req_headers,
        connect_info.as_ref().map(|ci| ci.0.ip()),
        "oauth_authorize",
    )
    .await
    {
        Ok(g) => g,
        Err(blocked) => return blocked.into_html_response(),
    };

    // Build redirect URI from the request's Host header
    let redirect_uri = build_callback_uri(&state, &req_headers).await;

    let client_ip =
        rate_limiter::extract_client_ip_with_peer(&req_headers, connect_info.map(|ci| ci.0.ip()));

    // The current stored row decides, not only the provider set in memory.
    let gated = match &state.config_db {
        Some(config_db) => {
            let db = config_db.lock().await;
            let loaded = ext_auth.get_provider(&provider_name);
            gate_sign_in(&state, &db, &provider_name, loaded.as_deref())
                .map(|_| db.provider_uid(&provider_name).ok().flatten())
        }
        None => Err((SignInFailure::NotSetUp, None)),
    };
    let provider_uid = match gated {
        Ok(uid) => uid,
        Err((failure, discovery)) => {
            if let Some(discovery) = discovery {
                discovery.run().await;
            }
            return failure_page(failure);
        }
    };

    // If discovery isn't cached yet, run it on-demand before initiating auth.
    // This avoids the "provider not ready" error on first click after startup.
    if let Some(provider) = ext_auth.get_provider(&provider_name) {
        if !provider.is_discovery_cached() {
            tracing::info!("Running on-demand OIDC discovery for '{}'", provider_name);
            // `discover` keeps the error on the provider: `initiate_auth`
            // answers it as `DiscoveryFailed` (it cannot be cured by a
            // retry) or `DiscoveryPending` (a provider that did not answer;
            // the background task retries it, so make sure one runs: the
            // cache TTL ran out and no task is left).
            if let Err(e) = provider.discover().await {
                tracing::warn!("On-demand discovery failed for '{}': {}", provider_name, e);
                if matches!(e, ExternalAuthError::DiscoveryUnreachable(_)) {
                    ext_auth.spawn_discovery();
                }
            }
        }
    }

    match ext_auth.initiate_auth(
        &provider_name,
        &redirect_uri,
        client_ip,
        next_url,
        provider_uid,
    ) {
        Ok(auth_req) => {
            // No `record_success`: starting a login proves no credential,
            // and the per-IP counter it would clear also guards secret
            // guessing on the other sign-in endpoints. The callback, which
            // proves the IdP login, resets it.
            drop(guard);
            // Bind the OAuth `state` token to THIS browser via a
            // short-lived cookie. On callback we cross-check the
            // query-string state against this cookie value; a hostile
            // page that learns a state token from logs / referrer /
            // an opened-callback-link can no longer drive the
            // victim's browser through the flow because they don't
            // have the cookie.
            //
            // SameSite=Lax is mandatory: the IdP→our-proxy redirect
            // is a cross-site GET, and Strict would drop the cookie.
            // Short max-age (5 min) bounds the flow window.
            let oauth_state_cookie = oauth_state_cookie(
                state.sessions.secure_cookies(),
                &auth_req.state,
                &req_headers,
            );
            (
                StatusCode::TEMPORARY_REDIRECT,
                [
                    (axum::http::header::LOCATION, auth_req.redirect_url),
                    (axum::http::header::SET_COOKIE, oauth_state_cookie),
                ],
            )
                .into_response()
        }
        // The cause of a discovery problem goes to the log, not to the visitor.
        Err(e @ ExternalAuthError::DiscoveryFailed(_)) => {
            tracing::error!("OIDC discovery failed for '{}': {}", provider_name, e);
            failure_page(SignInFailure::of(&e))
        }
        Err(e) => {
            tracing::warn!("OAuth authorize for '{}' failed: {}", provider_name, e);
            failure_page(SignInFailure::of(&e))
        }
    }
}

/// GET /api/admin/oauth/callback — OAuth callback handler.
/// Exchanges the authorization code for user identity, provisions/updates the user,
/// creates a session, and redirects to the admin UI.
pub async fn oauth_callback(
    State(state): State<Arc<AdminState>>,
    crate::api::admin::extract::PeerInfo(connect_info): crate::api::admin::extract::PeerInfo,
    super::extract::RedirectQuery(params): super::extract::RedirectQuery<OAuthCallbackQuery>,
    req_headers: HeaderMap,
) -> Response {
    tracing::info!(
        "OAuth callback: code={} state={} error={:?}",
        params
            .code
            .as_deref()
            .map(|c| crate::security::str_prefix(c, 10))
            .unwrap_or("none"),
        params
            .state
            .as_deref()
            .map(|s| crate::security::str_prefix(s, 10))
            .unwrap_or("none"),
        params.error,
    );

    // Rate limit OAuth callbacks to prevent abuse. The guard handles the
    // UNSPECIFIED fallback, lockout log, and progressive delay.
    //
    // Session binding needs the ORIGINAL `Option<IpAddr>` (not the
    // fallback) — a session created with UNSPECIFIED would incorrectly
    // bind to "any" address. Keep a separate `extract_client_ip` call
    // that preserves the `None` signal for session creation.
    let guard = match crate::rate_limiter::RateLimitGuard::enter(
        &state.rate_limiter,
        &req_headers,
        connect_info.as_ref().map(|ci| ci.0.ip()),
        "oauth_callback",
    )
    .await
    {
        Ok(g) => g,
        Err(blocked) => return blocked.into_html_response(),
    };

    // Check for provider error response
    if let Some(err) = &params.error {
        let desc = params
            .error_description
            .as_deref()
            .unwrap_or("No description");
        tracing::warn!("OAuth callback error: {} — {}", err, desc);
        guard.record_failure();
        return callback_failed(SignInFailure::ProviderRefused, None, &req_headers);
    }

    let code = match &params.code {
        Some(c) => c,
        None => {
            guard.record_failure();
            return callback_failed(SignInFailure::IncompleteAnswer, None, &req_headers);
        }
    };

    let state_token = match &params.state {
        Some(s) => s,
        None => {
            guard.record_failure();
            return callback_failed(SignInFailure::IncompleteAnswer, None, &req_headers);
        }
    };

    // CSRF defence: the `state` in the query MUST match the cookie
    // we dropped at `authorize`. A third party that learned the state
    // (logs / referrer / a poisoned-callback-link) can't drive THIS
    // browser through the flow because they don't have the cookie.
    // Done BEFORE consuming the pending entry so a forged callback
    // can't burn the legitimate user's state token.
    let cookie_state = extract_oauth_state_cookie(&req_headers);
    let state_binding_ok = cookie_state
        .as_deref()
        .map(|c| {
            use subtle::ConstantTimeEq;
            c.as_bytes().ct_eq(state_token.as_bytes()).into()
        })
        .unwrap_or(false);
    if !state_binding_ok {
        tracing::warn!(
            "OAuth callback rejected: state cookie mismatch (cookie_present={})",
            cookie_state.is_some()
        );
        guard.record_failure();
        return (
            [(
                axum::http::header::SET_COOKIE,
                oauth_state_clear_cookie(state.sessions.secure_cookies(), &req_headers),
            )],
            callback_failed(SignInFailure::OtherBrowser, None, &req_headers),
        )
            .into_response();
    }

    let ext_auth = match &state.external_auth {
        Some(ea) => ea,
        None => {
            return callback_failed(SignInFailure::NotSetUp, None, &req_headers);
        }
    };

    // Validate and consume the pending auth
    let pending = match ext_auth.consume_pending(state_token) {
        Ok(p) => p,
        Err(_) => {
            guard.record_failure();
            return callback_failed(SignInFailure::StateExpired, None, &req_headers);
        }
    };

    // Get the provider
    let provider = match ext_auth.get_provider(&pending.provider_name) {
        Some(p) => p,
        None => {
            return callback_failed(
                SignInFailure::NotSetUp,
                Some(&pending.provider_name),
                &req_headers,
            );
        }
    };

    // Exchange code for identity
    let redirect_uri = build_callback_uri(&state, &req_headers).await;
    let identity = match provider.exchange_code(code, &redirect_uri, &pending).await {
        Ok(id) => id,
        Err(e) => {
            tracing::error!(
                "OAuth code exchange failed for '{}': {}",
                pending.provider_name,
                e
            );
            return callback_failed(
                SignInFailure::of(&e),
                Some(&pending.provider_name),
                &req_headers,
            );
        }
    };

    // Check email_verified if required
    if provider.extra_config.require_email_verified() && !identity.email_verified {
        let failure = match identity.email {
            None => SignInFailure::NoEmail,
            Some(_) => SignInFailure::EmailNotVerified,
        };
        return callback_failed(failure, Some(&pending.provider_name), &req_headers);
    }

    // Get the config DB
    let config_db = match &state.config_db {
        Some(db) => db,
        None => {
            return callback_failed(
                SignInFailure::ServerError,
                Some(&pending.provider_name),
                &req_headers,
            );
        }
    };

    let db = config_db.lock().await;

    // A provider row that another row replaced under this name logs nobody in.
    let live_uid = db.provider_uid(&pending.provider_name).ok().flatten();
    if !same_provider_row(pending.provider_uid.as_deref(), live_uid.as_deref()) {
        drop(db);
        return callback_failed(
            SignInFailure::StateExpired,
            Some(&pending.provider_name),
            &req_headers,
        );
    }

    // The gate, under the lock that provisions: a row changed while this
    // login was in flight (disabled, refused, new secret) logs nobody in.
    let provider_config = match gate_sign_in(&state, &db, &pending.provider_name, Some(&provider)) {
        Ok(p) => p,
        Err((failure, discovery)) => {
            drop(db);
            if let Some(discovery) = discovery {
                discovery.run().await;
            }
            return callback_failed(failure, Some(&pending.provider_name), &req_headers);
        }
    };

    // Mapping rules, evaluated before the user lookup: a first login that
    // no rule matches creates no user (below).
    //
    // SECURITY: gate email-based rules on `email_verified` — an unverified email
    // (attacker-controllable on self-service IdPs) must not bootstrap a group
    // grant via an `*@corp.com → administrators` rule. Non-email rules are
    // unaffected. Login still succeeds as a bare identity with no email-derived
    // groups; only the mapping is gated. See mapping::filter_rules_for_email_verification.
    let rules = db.load_group_mapping_rules().unwrap_or_default();
    let rules = mapping::filter_rules_for_email_verification(&rules, &identity);
    let rule_groups = mapping::evaluate_mappings(&rules, &identity, provider_config.id);

    // Find or create the local user. `synced_change`: the login changed a
    // row that peers must see (not only `last_login` / `raw_claims`).
    let mut synced_change = false;
    // The gate proved that this row's issuer validated the token.
    let Some(subject) = SignInSubject::validated_by(&provider_config, &identity.subject) else {
        drop(db);
        return callback_failed(
            SignInFailure::ServerError,
            Some(&pending.provider_name),
            &req_headers,
        );
    };
    let (mut user, _is_new) = match db.find_external_identity(&subject) {
        Ok(Some(ext_id)) => {
            // Returning user — update their external identity
            synced_change |= ext_id.login_changes_synced_fields(
                identity.email.as_deref(),
                identity.name.as_deref(),
                identity.email_verified,
            );
            let _ = db.update_external_identity(
                ext_id.id,
                identity.email.as_deref(),
                identity.name.as_deref(),
                Some(&identity.raw_claims),
                identity.email_verified,
            );
            match db.get_user_by_id(ext_id.user_id) {
                Ok(user) => (user, false),
                Err(e) => {
                    tracing::error!("Failed to load user {}: {}", ext_id.user_id, e);
                    return callback_failed(
                        SignInFailure::ServerError,
                        Some(&pending.provider_name),
                        &req_headers,
                    );
                }
            }
        }
        Ok(None) if !first_login_allowed(&rule_groups, &provider.extra_config) => {
            tracing::warn!(
                "OAuth login refused for '{}' via '{}': no group mapping rule matches",
                identity.email.as_deref().unwrap_or("<no email>"),
                pending.provider_name
            );
            audit_login_refused(
                identity.email.as_deref().unwrap_or(""),
                &pending.provider_name,
                &req_headers,
            );
            return failure_page(SignInFailure::NoAccess);
        }
        Ok(None) => {
            // First login — auto-provision local IAM user
            // The IdP controls this string: strip a reserved prefix.
            let display_name = identity
                .name
                .as_deref()
                .or(identity.email.as_deref())
                .map(crate::iam::types::strip_reserved_principal_prefix)
                // `.`/`..` would be a path segment in `${iam:username}`.
                .filter(|n| !matches!(*n, "" | "." | ".."))
                .unwrap_or("external-user");

            let ak = keygen::generate_access_key_id();
            let sk = keygen::generate_secret_access_key();

            // User and identity link in one transaction: a failed link
            // must not leave a user that no login can ever find again.
            match db.iam_write(&WriteActor::unattended(Unattended::SignIn), |tx| {
                tx.provision_external_user(
                    display_name,
                    &ak,
                    &sk,
                    &subject,
                    identity.email.as_deref(),
                    identity.name.as_deref(),
                    Some(&identity.raw_claims),
                    identity.email_verified,
                )
            }) {
                Ok((user, _)) => {
                    synced_change = true;
                    tracing::info!(
                        "Auto-provisioned external user '{}' (id={}) via '{}'",
                        user.name,
                        user.id,
                        pending.provider_name
                    );
                    (user, true)
                }
                Err(crate::config_db::ConfigDbError::Refused(why)) => {
                    tracing::warn!(
                        "OAuth sign-in via '{}' refused: {why}",
                        pending.provider_name
                    );
                    audit_log_traffic(
                        "sign_in_refused_identity_held",
                        "",
                        &pending.provider_name,
                        &req_headers,
                    );
                    return failure_page(SignInFailure::IdentityHeld);
                }
                Err(e) => {
                    tracing::error!("Failed to create external user: {}", e);
                    return callback_failed(
                        SignInFailure::ServerError,
                        Some(&pending.provider_name),
                        &req_headers,
                    );
                }
            }
        }
        Err(e) => {
            tracing::error!("External identity lookup failed: {}", e);
            return callback_failed(
                SignInFailure::ServerError,
                Some(&pending.provider_name),
                &req_headers,
            );
        }
    };

    // Check if user is enabled
    if !user.enabled {
        return callback_failed(
            SignInFailure::AccountDisabled,
            Some(&pending.provider_name),
            &req_headers,
        );
    }

    // A key that a sync merge gave to another user authenticates nothing: the
    // sign-in gives the user a new pair (`enabled` stays as it is).
    if crate::iam::keygen::is_stand_in_key(&user.access_key_id) {
        let (ak, sk) = (
            keygen::generate_access_key_id(),
            keygen::generate_secret_access_key(),
        );
        let sign_in = WriteActor::unattended(Unattended::SignIn);
        match db.iam_write(&sign_in, |tx| tx.replace_stand_in_key(user.id, &ak, &sk)) {
            Ok(true) => {
                synced_change = true;
                // The session's S3 credentials below are the new pair.
                user.access_key_id = ak;
                user.secret_access_key = sk;
            }
            Ok(false) => {}
            Err(e) => {
                tracing::error!(
                    "Failed to replace the stand-in key of user {}: {}",
                    user.id,
                    e
                );
                return callback_failed(
                    SignInFailure::ServerError,
                    Some(&pending.provider_name),
                    &req_headers,
                );
            }
        }
    }

    // MERGE the rule groups with existing memberships.
    // Manual group assignments (e.g., admin added user to "administrators" via GUI)
    // are preserved — mapping rules only ADD groups, never remove manually-assigned ones.
    let existing_groups = db.get_user_group_ids(user.id).unwrap_or_default();
    let merged = merge_group_memberships(existing_groups.clone(), &rule_groups);
    if merged != existing_groups {
        synced_change = true;
        let sign_in = WriteActor::unattended(Unattended::SignIn);
        match db.iam_write(&sign_in, |tx| tx.add_sign_in_memberships(user.id, &merged)) {
            Ok(()) => {
                let gained = vec![(user.id, added_groups(&existing_groups, &merged))];
                for (action, target) in mapped_member_lines(&db, &gained) {
                    audit_log_traffic(action, &user.name, &target, &req_headers);
                }
            }
            Err(e) => tracing::warn!(
                "Failed to update group memberships for user {}: {}",
                user.id,
                e
            ),
        }
    }

    // Rebuild IAM index to reflect the new/updated user and group memberships.
    // This handler returns a redirect Response (not a Result), so
    // we can't `?`-propagate here — but a swallowed rebuild error would leave
    // the just-provisioned user invisible to auth, so log it loudly.
    if let Err(e) = rebuild_iam_index(&db, &state.iam_state) {
        tracing::error!(
            "OAuth callback: IAM index rebuild failed after provisioning '{}' (status {})",
            user.name,
            e.status_code()
        );
    }
    // The binding of the row this transaction found; the session is minted only from it.
    let binding = db.read_binding(user.id).ok().flatten();

    // Trigger config DB sync, unless the login changed only its own
    // login-time columns.
    drop(db); // Release lock before triggering sync
    if synced_change {
        trigger_config_sync(&state);
    }

    // An IdP login proves no secret the proxy holds: the per-IP count
    // stays.
    drop(guard);

    // Only an EFFECTIVE admin (direct or group-inherited permissions, read
    // from the index rebuilt above) gets the admin surface. Everyone else gets
    // the browser-only session kind, the same as an IAM non-admin's
    // browser-connect: stored S3 credentials, no admin API.
    let published_ref = {
        let iam = state.iam_state.load();
        let Ok(view) = state.credential_view(&iam) else {
            return callback_failed(
                SignInFailure::CredentialStoreNotReady,
                Some(&pending.provider_name),
                &req_headers,
            );
        };
        match (view, &binding) {
            (crate::iam::IamState::Iam(index), Some(b)) => index
                .user_by_binding(b)
                .map(|p| crate::iam::user_ref::UserRef::of(&p)),
            _ => None,
        }
    };
    let Some(user_ref) = published_ref else {
        tracing::warn!(
            "OAuth sign-in of user {} refused: the user changed during the sign-in",
            user.id
        );
        return callback_failed(
            SignInFailure::IamChanged,
            Some(&pending.provider_name),
            &req_headers,
        );
    };
    let auth_method = AuthMethod::External {
        provider_name: pending.provider_name.clone(),
        user: user_ref,
    };
    let client_ip = rate_limiter::extract_client_ip_with_peer(
        &req_headers,
        connect_info.as_ref().map(|ci| ci.0.ip()),
    );
    // The user is judged against the IAM index only once it is confirmed.
    let Ok(is_admin) = super::auth::oauth_mint_verdict(
        &state.s3_state.coordination,
        &state.iam_state.load(),
        &auth_method,
        client_ip,
    ) else {
        return callback_failed(
            SignInFailure::CredentialStoreNotReady,
            Some(&pending.provider_name),
            &req_headers,
        );
    };
    let session_kind = if is_admin {
        crate::session::SessionKind::AdminGui
    } else {
        crate::session::SessionKind::S3BrowserLift
    };

    // Rotate the session via the single mint constructor (drop→create order).
    // The IP is recomputed from the same (headers, peer) inputs used for
    // rate-limiting above, so session validation sees the same value.
    let token = super::auth::mint_session(
        &state,
        &req_headers,
        connect_info.as_ref(),
        auth_method,
        session_kind,
        &user.name,
    );
    let token = match token {
        Ok(token) => token,
        Err(e) => {
            tracing::warn!("OAuth callback: no session for '{}': {}", user.name, e);
            return callback_failed(
                SignInFailure::SessionsFull,
                Some(&pending.provider_name),
                &req_headers,
            );
        }
    };

    // Auto-populate S3 credentials
    super::auth::auto_populate_s3_creds(
        &state,
        &token,
        user.access_key_id.clone(),
        user.secret_access_key.clone(),
    )
    .await;

    let cookie =
        super::auth::session_cookie_with_headers(&state.sessions, &token, Some(&req_headers));
    let clear_oauth_state = oauth_state_clear_cookie(state.sessions.secure_cookies(), &req_headers);

    // Determine redirect target:
    // 1. Use the `next` param from the original authorize request (stored in PendingAuth)
    // 2. If `next` points to admin and user isn't admin, fall back to browse
    // 3. Default to browse
    let redirect_to = pending
        .redirect_to
        .as_deref()
        .map(|next| {
            // If the requested path requires admin privileges, check if user has them
            if next.starts_with("/_/admin") && !is_admin {
                "/_/browse" // Fall back — user can't access admin
            } else {
                next
            }
        })
        .unwrap_or("/_/browse");

    tracing::info!(
        "OAuth login successful for '{}' (admin={}) — redirecting to {}",
        user.name,
        is_admin,
        redirect_to
    );

    // Build the response manually to ensure Set-Cookie is included with the redirect.
    //
    // Defence-in-depth: the `next` validator at top of the authorize
    // handler already filters control bytes out of `redirect_to`, so
    // `header(LOCATION, redirect_to)` should never reject the value.
    // But if a future refactor weakens that validator, `.unwrap()`
    // here would panic on attacker-controlled input (E-P0-1). Map a
    // builder failure to "redirect to /_/browse with the cookie" so
    // the request can never panic the task.
    match Response::builder()
        .status(StatusCode::FOUND)
        .header(header::LOCATION, redirect_to)
        .header(header::SET_COOKIE, &cookie)
        .header(header::SET_COOKIE, &clear_oauth_state)
        .body(axum::body::Body::empty())
    {
        Ok(resp) => resp.into_response(),
        Err(e) => {
            tracing::error!(
                "OAuth callback: failed to build redirect response (redirect_to={:?}): {}",
                redirect_to,
                e
            );
            Response::builder()
                .status(StatusCode::FOUND)
                .header(header::LOCATION, "/_/browse")
                .header(header::SET_COOKIE, cookie)
                .body(axum::body::Body::empty())
                .map(|r| r.into_response())
                .unwrap_or_else(|e| {
                    AdminError::internal(format!("OAuth callback redirect: {e}")).into_response()
                })
        }
    }
}

// ── Provider CRUD (protected endpoints) ──

/// Hide a provider's client secret in an API response. Every response that
/// carries a provider goes through this: list, create and update.
fn mask_client_secret(mut p: AuthProviderConfig) -> AuthProviderConfig {
    if p.client_secret.is_some() {
        p.client_secret = Some("****".to_string());
    }
    p
}

/// 422 naming the problem.
fn invalid_provider(msg: String) -> Response {
    AdminError::status(StatusCode::UNPROCESSABLE_ENTITY, msg).into_response()
}

/// Save-time check of a provider (type, issuer URL against the provider's
/// network policy, `extra_config` types, the CA file).
fn check_provider(
    provider_type: &str,
    issuer_url: Option<&str>,
    extra_config: Option<&crate::iam::external_auth::settings::ProviderSettings>,
) -> Result<(), String> {
    crate::iam::external_auth::validate_provider(provider_type, issuer_url, extra_config, true)
}

/// Pure: the check of a provider as it will be after `body`. An edit that names
/// no `extra_config` keeps refused stored settings, so the row stays refused for
/// sign-in; it passes unless it moves the issuer or the type.
fn check_provider_update(
    current: &AuthProviderConfig,
    body: &UpdateAuthProviderRequest,
) -> Result<(), String> {
    let kept_refusal = match &body.extra_config {
        Some(_) => None,
        None => current.extra_config.as_ref().and_then(|s| s.refusal()),
    };
    if let Some(why) = kept_refusal {
        let moves = body
            .provider_type
            .as_deref()
            .is_some_and(|t| t != current.provider_type)
            || body
                .issuer_url
                .as_deref()
                .is_some_and(|u| Some(u) != current.issuer_url.as_deref());
        return match moves {
            true => Err(format!(
                "{why}. Send a valid extra_config with the new issuer_url or provider_type"
            )),
            false => Ok(()),
        };
    }
    check_provider(
        body.provider_type
            .as_deref()
            .unwrap_or(&current.provider_type),
        body.issuer_url.as_deref().or(current.issuer_url.as_deref()),
        body.extra_config.as_ref().or(current.extra_config.as_ref()),
    )
}

/// GET /api/admin/ext-auth/providers — list all providers (secrets masked).
pub async fn list_providers(
    State(state): State<Arc<AdminState>>,
) -> Result<impl IntoResponse, AdminError> {
    let providers =
        super::with_config_db(&state, "load auth providers", |db| db.load_auth_providers()).await?;
    let providers: Vec<_> = providers
        .into_iter()
        .map(|p| versioned_provider(p, mask_client_secret))
        .collect();
    Ok(Json(providers))
}

/// POST /api/admin/ext-auth/providers — create a new provider.
pub async fn create_provider(
    State(state): State<Arc<AdminState>>,
    req_headers: HeaderMap,
    AdminJson(body): AdminJson<CreateAuthProviderRequest>,
) -> Response {
    if let Err(e) = check_provider(
        &body.provider_type,
        body.issuer_url.as_deref(),
        body.extra_config.as_ref(),
    ) {
        return invalid_provider(e);
    }
    let provider = match super::with_config_db(&state, "create auth provider", |db| {
        db.create_auth_provider(&body)
    })
    .await
    {
        Ok(p) => p,
        Err(status) => return status.into_response(),
    };

    audit_log("create_auth_provider", "", &body.name, &req_headers);
    // The row is durable: the peers get it also when the rebuild fails.
    trigger_config_sync(&state);
    if let Err(status) = rebuild_external_auth(&state).await {
        return status.into_response();
    }

    (
        StatusCode::CREATED,
        Json(versioned_provider(provider, mask_client_secret)),
    )
        .into_response()
}

/// What a provider edit did to its issuer and sign-in links.
struct IssuerEdit {
    /// The provider name before the edit (its sessions carry it).
    name: String,
    old: IssuerId,
    new: IssuerId,
    /// Links of the old issuer: moved when `kept`, else inactive.
    links: usize,
    kept: bool,
}

/// The host of an issuer URL, for audit lines.
fn issuer_host(issuer: &IssuerId) -> String {
    reqwest::Url::parse(issuer.as_str())
        .ok()
        .and_then(|u| u.host_str().map(str::to_string))
        .unwrap_or_else(|| issuer.to_string())
}

/// The check and the write of a provider edit, under ONE config DB lock:
/// the row that is judged is the row that is written.
async fn update_provider_row(
    state: &Arc<AdminState>,
    id: i64,
    sent: &RowPrecondition,
    body: &UpdateAuthProviderRequest,
    req_headers: &HeaderMap,
) -> Result<(AuthProviderConfig, Option<IssuerEdit>), Response> {
    let refused = |e: AdminError| e.into_response();
    let db = state
        .config_db
        .as_ref()
        .ok_or_else(|| refused(AdminError::no_config_db()))?;
    let db = db.lock().await;
    let current = db.get_auth_provider(id).map_err(|e| refused(e.into()))?;
    let row = check_if_match(sent, &current).map_err(refused)?;
    check_provider_update(&current, body).map_err(invalid_provider)?;
    let (old, new) = (
        current.issuer(),
        body.issuer_url.as_deref().map(IssuerId::parse),
    );
    let edit = match new.filter(|n| *n != old) {
        None => None,
        Some(new) => {
            let links = db
                .links_of_issuer(id, &old)
                .map_err(|e| refused(e.into()))?;
            let clash = if body.keep_links {
                db.kept_links_conflicts(id, &old, &new)
                    .map_err(|e| refused(e.into()))?
            } else {
                Vec::new()
            };
            if !clash.is_empty() {
                audit_log(
                    "provider_links_kept_refused",
                    "",
                    &format!("{}: {} conflicts", current.name, clash.len()),
                    req_headers,
                );
            }
            Some(IssuerEdit {
                name: current.name.to_string(),
                old,
                new,
                links,
                kept: body.keep_links,
            })
        }
    };
    let updated = db.update_auth_provider(&row, body).map_err(|e| {
        tracing::warn!("Failed to update auth provider {id}: {e}");
        refused(e.into())
    })?;
    Ok((updated, edit))
}

/// PUT /api/admin/ext-auth/providers/:id — update a provider.
pub async fn update_provider(
    State(state): State<Arc<AdminState>>,
    AdminPath(id): AdminPath<i64>,
    req_headers: HeaderMap,
    sent: RowPrecondition,
    VersionedJson(body): VersionedJson<UpdateAuthProviderRequest>,
) -> Response {
    let (updated, edit) = match update_provider_row(&state, id, &sent, &body, &req_headers).await {
        Ok(p) => p,
        Err(refusal) => return refusal,
    };

    audit_log("update_auth_provider", "", &updated.name, &req_headers);
    if let Some(edit) = &edit {
        let (old, new) = (issuer_host(&edit.old), issuer_host(&edit.new));
        let inactive = if edit.kept { 0 } else { edit.links };
        audit_log(
            "provider_issuer_changed",
            "",
            &format!(
                "{}: {old} -> {new}, {inactive} links inactive",
                updated.name
            ),
            &req_headers,
        );
        if edit.kept {
            audit_log(
                "provider_links_kept",
                "",
                &format!("{}: {} links moved", updated.name, edit.links),
                &req_headers,
            );
        }
    }
    // The row is durable: the peers get it also when the rebuild fails.
    trigger_config_sync(&state);
    if let Err(status) = rebuild_external_auth(&state).await {
        // The saved issuer changed with no rebuild to see it: end the sessions here.
        if let Some(edit) = &edit {
            state.sessions.revoke_external_provider(&edit.name);
            state
                .sessions
                .revoke_external_provider(updated.name.as_str());
        }
        return status.into_response();
    }

    Json(versioned_provider(updated, mask_client_secret)).into_response()
}

/// DELETE /api/admin/ext-auth/providers/:id — delete a provider, its mapping rules and its sign-in links (named in the body).
pub async fn delete_provider(
    State(state): State<Arc<AdminState>>,
    AdminPath(id): AdminPath<i64>,
    req_headers: HeaderMap,
    sent: RowPrecondition,
    named: Option<VersionedJson<ProviderDependants>>,
) -> Result<impl IntoResponse, AdminError> {
    let (target, name) = {
        let db = state
            .config_db
            .as_ref()
            .ok_or_else(AdminError::no_config_db)?;
        let db = db.lock().await;
        let (row, current) =
            check_delete::<AuthProviderConfig>(&sent, named.as_ref().map(|b| &b.0), &db, id)?;
        db.delete_auth_provider(&row)?;
        let name = current.name.to_string();
        (super::named_target(Some(&name), id), name)
    };

    audit_log("delete_auth_provider", "", &target, &req_headers);
    trigger_config_sync(&state);
    if let Err(e) = rebuild_external_auth(&state).await {
        // The row is gone with no rebuild to see it: end its sessions here.
        state.sessions.revoke_external_provider(&name);
        return Err(e);
    }

    Ok(StatusCode::NO_CONTENT)
}

/// Body of the Test Connection routes: the provider form as it is now,
/// saved or not. An absent field keeps the saved value; an absent or blank
/// `client_secret` keeps the saved secret (the form never shows it). The
/// form fields that the test does not read are accepted, so the GUI can
/// send its whole form; an unknown field is refused.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TestProviderRequest {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub provider_type: Option<String>,
    #[serde(default)]
    pub enabled: Option<bool>,
    #[serde(default)]
    pub priority: Option<i64>,
    #[serde(default)]
    pub display_name: Option<String>,
    #[serde(default)]
    pub client_id: Option<String>,
    #[serde(default)]
    pub client_secret: Option<String>,
    #[serde(default)]
    pub issuer_url: Option<String>,
    #[serde(default)]
    pub scopes: Option<String>,
    #[serde(default)]
    pub extra_config: Option<crate::iam::external_auth::settings::ProviderSettings>,
}

/// What a Test Connection builds its OIDC client from.
#[derive(Debug, PartialEq)]
pub(crate) struct ProviderTestConfig {
    pub name: String,
    pub client_id: String,
    pub client_secret: String,
    pub issuer_url: String,
    pub scopes: String,
    pub extra_config: crate::iam::external_auth::settings::ProviderSettings,
}

/// Pure: the form over the saved provider (if any). `Err` names the
/// missing field; the handler answers it as a failed test, not an error.
pub(crate) fn resolve_provider_test(
    saved: Option<&crate::config_db::auth_providers::AuthProviderConfig>,
    form: TestProviderRequest,
) -> Result<ProviderTestConfig, String> {
    let non_blank = |v: Option<String>| v.filter(|s| !s.trim().is_empty());
    // A field the form sends wins, also a blank one (a cleared field).
    let pick = |form: Option<String>, saved: Option<&String>| match form {
        Some(v) => non_blank(Some(v)),
        None => non_blank(saved.cloned()),
    };
    let client_id = pick(form.client_id, saved.and_then(|p| p.client_id.as_ref()))
        .ok_or("provider has no client_id")?;
    let issuer_url = pick(form.issuer_url, saved.and_then(|p| p.issuer_url.as_ref()))
        .ok_or("provider has no issuer_url")?;
    // Blank = keep: the form never holds the saved secret.
    let client_secret = non_blank(form.client_secret)
        .or_else(|| saved.and_then(|p| p.client_secret.clone()))
        .unwrap_or_default();
    Ok(ProviderTestConfig {
        name: form
            .name
            .or_else(|| saved.map(|p| p.name.to_string()))
            .unwrap_or_default(),
        client_id,
        client_secret,
        issuer_url,
        scopes: form
            .scopes
            .or_else(|| saved.map(|p| p.scopes.clone()))
            .unwrap_or_else(|| "openid email profile".to_string()),
        extra_config: form
            .extra_config
            .or_else(|| saved.and_then(|p| p.extra_config.clone()))
            .unwrap_or_default(),
    })
}

/// The optional JSON body of a test route. Empty = test the saved provider.
fn test_form(body: &[u8]) -> Result<TestProviderRequest, AdminError> {
    if body.iter().all(u8::is_ascii_whitespace) {
        return Ok(TestProviderRequest::default());
    }
    let value =
        serde_json::from_slice(body).map_err(|e| AdminError::invalid(format!("test body: {e}")))?;
    super::extract::from_value(value)
}

/// Run the discovery test. A config the test cannot use is a failed test
/// (200 `success: false`), like an unreachable issuer.
async fn run_provider_test(
    saved: Option<&crate::config_db::auth_providers::AuthProviderConfig>,
    form: TestProviderRequest,
) -> crate::iam::external_auth::types::ProviderTestResult {
    use crate::iam::external_auth::oidc::OidcProvider;
    let failed = |error: String| crate::iam::external_auth::types::ProviderTestResult {
        success: false,
        issuer: None,
        authorization_endpoint: None,
        error: Some(error),
    };
    let cfg = match resolve_provider_test(saved, form) {
        Ok(c) => c,
        Err(e) => return failed(e),
    };
    let oidc = OidcProvider::new(
        cfg.name,
        cfg.client_id,
        cfg.client_secret,
        cfg.issuer_url,
        cfg.scopes,
        cfg.extra_config,
    );
    oidc.test_connection().await.unwrap_or_else(|e| {
        tracing::warn!("Provider test failed: {e}");
        failed(format!("provider test failed: {e}"))
    })
}

/// POST /api/admin/ext-auth/providers/:id/test — test provider connectivity.
/// An optional JSON body ([`TestProviderRequest`]) tests the unsaved form
/// over the saved provider; nothing is saved.
pub async fn test_provider(
    State(state): State<Arc<AdminState>>,
    AdminPath(id): AdminPath<i64>,
    body: axum::body::Bytes,
) -> Result<impl IntoResponse, AdminError> {
    let form = test_form(&body)?;
    let db = state
        .config_db
        .as_ref()
        .ok_or_else(AdminError::no_config_db)?;
    let db = db.lock().await;
    let provider_config = db.get_auth_provider(id).inspect_err(|e| {
        tracing::error!("Failed to load auth provider {}: {}", id, e);
    })?;
    drop(db);
    Ok(Json(run_provider_test(Some(&provider_config), form).await))
}

/// POST /api/admin/ext-auth/providers/test — test a provider that is not
/// saved yet (the create form). The body is the form.
pub async fn test_unsaved_provider(
    body: axum::body::Bytes,
) -> Result<impl IntoResponse, AdminError> {
    let form = test_form(&body)?;
    Ok(Json(run_provider_test(None, form).await))
}

// ── Group Mapping Rules (protected) ──

/// GET /api/admin/ext-auth/mappings — list all mapping rules.
pub async fn list_mappings(
    State(state): State<Arc<AdminState>>,
) -> Result<impl IntoResponse, AdminError> {
    let rules = super::with_config_db(&state, "load mapping rules", |db| {
        db.load_group_mapping_rules()
    })
    .await?;
    let rules: Vec<_> = rules.into_iter().map(|r| versioned(r, |r| r)).collect();
    Ok(Json(rules))
}

/// POST /api/admin/ext-auth/mappings — create a mapping rule.
pub async fn create_mapping(
    State(state): State<Arc<AdminState>>,
    SessionWriter(actor): SessionWriter,
    req_headers: HeaderMap,
    AdminJson(body): AdminJson<CreateMappingRuleRequest>,
) -> Result<impl IntoResponse, AdminError> {
    let db = state
        .config_db
        .as_ref()
        .ok_or_else(AdminError::no_config_db)?;
    let db = db.lock().await;

    validate_mapping_rule(&body.match_type, &body.match_value).map_err(AdminError::invalid)?;

    let rule = db
        .iam_write(&actor, |tx| tx.create_group_mapping_rule(&body))
        .inspect_err(|e| {
            tracing::error!("Failed to create mapping rule: {}", e);
        })?;
    let target = rule_target(&db, &rule);

    // The rebuild makes group resolution reflect the new rule.
    let rebuild_result = rebuild_iam_index(&db, &state.iam_state);
    drop(db);
    after_iam_write(
        rebuild_result,
        || trigger_config_sync(&state),
        || audit_log("create_mapping_rule", "admin", &target, &req_headers),
    )?;

    Ok((StatusCode::CREATED, Json(versioned(rule, |r| r))))
}

/// PUT /api/admin/ext-auth/mappings/:id — update a mapping rule.
pub async fn update_mapping(
    State(state): State<Arc<AdminState>>,
    SessionWriter(actor): SessionWriter,
    AdminPath(id): AdminPath<i64>,
    req_headers: HeaderMap,
    sent: RowPrecondition,
    VersionedJson(body): VersionedJson<UpdateMappingRuleRequest>,
) -> Result<impl IntoResponse, AdminError> {
    // Validate match_type / match_value when either is being changed.
    // On a partial update we may have a type without a value (or vice
    // versa); only run the full validator when both are present, but
    // still reject a bad match_type on its own.
    match (body.match_type.as_deref(), body.match_value.as_deref()) {
        (Some(mt), Some(mv)) => {
            validate_mapping_rule(mt, mv).map_err(AdminError::invalid)?;
        }
        (Some(mt), None) => {
            validate_match_type(mt).map_err(AdminError::invalid)?;
        }
        _ => {}
    }

    let db = state
        .config_db
        .as_ref()
        .ok_or_else(AdminError::no_config_db)?;
    let db = db.lock().await;

    let row = check_if_match(&sent, &db.get_group_mapping_rule(id)?)?;
    let rule = db
        .iam_write(&actor, |tx| tx.update_group_mapping_rule(&row, &body))
        .inspect_err(|e| {
            tracing::warn!("Failed to update mapping rule: {}", e);
        })?;
    let target = rule_target(&db, &rule);

    let rebuild_result = rebuild_iam_index(&db, &state.iam_state);
    drop(db);
    after_iam_write(
        rebuild_result,
        || trigger_config_sync(&state),
        || audit_log("update_mapping_rule", "admin", &target, &req_headers),
    )?;

    Ok(Json(versioned(rule, |r| r)))
}

/// DELETE /api/admin/ext-auth/mappings/:id — delete a mapping rule.
pub async fn delete_mapping(
    State(state): State<Arc<AdminState>>,
    SessionWriter(actor): SessionWriter,
    AdminPath(id): AdminPath<i64>,
    req_headers: HeaderMap,
    sent: RowPrecondition,
) -> Result<impl IntoResponse, AdminError> {
    let db = state
        .config_db
        .as_ref()
        .ok_or_else(AdminError::no_config_db)?;
    let db = db.lock().await;
    let rule = db.get_group_mapping_rule(id)?;
    let row = check_if_match(&sent, &rule)?;
    let target = rule_target(&db, &rule);

    db.iam_write(&actor, |tx| tx.delete_group_mapping_rule(&row))
        .inspect_err(|e| {
            tracing::warn!("Failed to delete mapping rule: {}", e);
        })?;

    let rebuild_result = rebuild_iam_index(&db, &state.iam_state);
    drop(db);
    after_iam_write(
        rebuild_result,
        || trigger_config_sync(&state),
        || audit_log("delete_mapping_rule", "admin", &target, &req_headers),
    )?;

    Ok(StatusCode::NO_CONTENT)
}

/// POST /api/admin/ext-auth/mappings/preview — preview which groups an email would match.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PreviewRequest {
    email: String,
}

#[derive(Serialize)]
pub struct PreviewResponse {
    group_ids: Vec<i64>,
    group_names: Vec<String>,
}

pub async fn preview_mapping(
    State(state): State<Arc<AdminState>>,
    AdminJson(body): AdminJson<PreviewRequest>,
) -> Result<impl IntoResponse, AdminError> {
    let db = state
        .config_db
        .as_ref()
        .ok_or_else(AdminError::no_config_db)?;
    let db = db.lock().await;

    let rules = db.load_group_mapping_rules().inspect_err(|e| {
        tracing::error!("Failed to load mapping rules: {}", e);
    })?;

    let group_ids = mapping::preview_email_mappings(&rules, &body.email);

    // Resolve group names
    let groups = db.load_groups().unwrap_or_default();
    let group_names: Vec<String> = group_ids
        .iter()
        .filter_map(|id| groups.iter().find(|g| g.id == *id).map(|g| g.name.clone()))
        .collect();

    Ok(Json(PreviewResponse {
        group_ids,
        group_names,
    }))
}

// ── External Identities (protected) ──

/// GET /api/admin/ext-auth/identities — list all external identities.
pub async fn list_identities(
    State(state): State<Arc<AdminState>>,
) -> Result<impl IntoResponse, AdminError> {
    let identities = super::with_config_db(&state, "load external identities", |db| {
        db.list_external_identities()
    })
    .await?;
    Ok(Json(identities))
}

/// POST /api/admin/ext-auth/sync-memberships — re-evaluate all external users' groups.
#[derive(Serialize)]
pub struct SyncResult {
    users_updated: usize,
    memberships_changed: usize,
}

pub async fn sync_memberships(
    State(state): State<Arc<AdminState>>,
    SessionWriter(actor): SessionWriter,
    req_headers: HeaderMap,
) -> Result<impl IntoResponse, AdminError> {
    let db = state
        .config_db
        .as_ref()
        .ok_or_else(AdminError::no_config_db)?;
    let db = db.lock().await;

    let rules = db.load_group_mapping_rules().unwrap_or_default();
    let identities = db.list_external_identities().unwrap_or_default();
    let providers = db.load_auth_providers().unwrap_or_default();

    // One write for every user: the judge sees the whole sync.
    let (users_updated, memberships_changed, gained) = db.iam_write(&actor, |tx| {
        let mut users_updated = 0;
        let mut memberships_changed = 0;
        let mut gained = Vec::new();

        for ext_id in &identities {
            // Skip identities whose provider has been deleted
            if !providers.iter().any(|p| p.id == ext_id.provider_id) {
                continue;
            }

            // Build a minimal identity info for mapping evaluation. Carry the
            // STORED `email_verified` (not a hardcoded true) so the gate below
            // matches what the live OAuth callback would grant.
            let identity_info = crate::iam::external_auth::types::ExternalIdentityInfo {
                subject: ext_id.external_sub.clone(),
                email: ext_id.email.clone(),
                email_verified: ext_id.email_verified,
                name: ext_id.display_name.clone(),
                groups: vec![],
                raw_claims: ext_id.raw_claims.clone().unwrap_or(serde_json::json!({})),
            };

            // SECURITY: same email-verification gate as the OAuth callback — an
            // unverified email must not bootstrap an email-based group mapping on a
            // re-sync. See mapping::filter_rules_for_email_verification.
            let gated_rules = mapping::filter_rules_for_email_verification(&rules, &identity_info);
            let rule_groups =
                mapping::evaluate_mappings(&gated_rules, &identity_info, ext_id.provider_id);
            let current_groups = tx.get_user_group_ids(ext_id.user_id).unwrap_or_default();

            // Merge: add rule-matched groups to existing memberships (preserve manual assignments)
            let merged = merge_group_memberships(current_groups.clone(), &rule_groups);

            if merged != current_groups {
                if let Err(e) = tx.add_sign_in_memberships(ext_id.user_id, &merged) {
                    tracing::warn!(
                        "Failed to sync memberships for user {}: {}",
                        ext_id.user_id,
                        e
                    );
                    continue;
                }
                gained.push((ext_id.user_id, added_groups(&current_groups, &merged)));
                memberships_changed += symmetric_diff_count(&current_groups, &merged);
                users_updated += 1;
            }
        }
        Ok::<_, AdminError>((users_updated, memberships_changed, gained))
    })?;

    if users_updated > 0 {
        let lines = mapped_member_lines(&db, &gained);
        let rebuild_result = rebuild_iam_index(&db, &state.iam_state);
        drop(db);
        after_iam_write(
            rebuild_result,
            || trigger_config_sync(&state),
            || {
                for (action, target) in &lines {
                    audit_log(action, "admin", target, &req_headers);
                }
            },
        )?;
    }

    Ok(Json(SyncResult {
        users_updated,
        memberships_changed,
    }))
}

// ── Helpers ──

/// The set of valid `match_type` discriminants for a group mapping rule.
const VALID_MAPPING_MATCH_TYPES: &[&str] = &[
    "email_exact",
    "email_domain",
    "email_glob",
    "email_regex",
    "claim_value",
];

/// Pure validator for a mapping-rule `match_type`. Returns `Err` with a
/// human-readable reason if the type is not one of the known kinds.
fn validate_match_type(match_type: &str) -> Result<(), String> {
    if VALID_MAPPING_MATCH_TYPES.contains(&match_type) {
        Ok(())
    } else {
        Err(format!("invalid match_type: {match_type}"))
    }
}

/// Pure validator for a complete group mapping rule `(match_type, match_value)`
/// pair. Enforces the known `match_type` set and, for `email_regex`, that the
/// value compiles as a regex. Shared by `create_mapping` and `update_mapping`
/// so the two handlers can't drift.
pub(crate) fn validate_mapping_rule(match_type: &str, match_value: &str) -> Result<(), String> {
    validate_match_type(match_type)?;
    if match_type == "email_regex"
        && crate::iam::external_auth::mapping::compile_email_regex(match_value).is_err()
    {
        return Err(format!("invalid email_regex pattern: {match_value}"));
    }
    Ok(())
}

/// Pure: the boot warning for OAuth providers without
/// `advanced.public_url`. The callback URI then follows the request's
/// `Host` header, and only the IdP's redirect registration bounds it.
pub fn oauth_public_url_warning(has_providers: bool, public_url: Option<&str>) -> Option<String> {
    (has_providers && public_url.is_none()).then(|| {
        "OAuth providers are configured, but advanced.public_url (DGP_PUBLIC_URL) is not \
         set: the OAuth callback URI follows the Host header of each request. Set it to the \
         public URL of the proxy (for example https://s3.acme.example), so that the callback \
         always goes to that host."
            .to_string()
    })
}

/// Build the OAuth callback URI: from `advanced.public_url` when set,
/// else from the request headers.
async fn build_callback_uri(state: &AdminState, headers: &HeaderMap) -> String {
    let public_url = state.config.read().await.public_url.clone();
    // The same trust rule as every proxy header: a trusted proxy's peer.
    build_callback_uri_with(
        public_url.as_deref(),
        headers,
        crate::rate_limiter::from_trusted_proxy(None),
    )
}

/// Pure: the callback URI that `advanced.public_url` pins, or `None`
/// when it is unset (the URI then follows the request). `GET /config`
/// reports it, so the GUI shows the URI that the proxy sends to the IdP.
pub fn pinned_callback_uri(public_url: Option<&str>) -> Option<String> {
    public_url.map(|base| format!("{}/_/api/admin/oauth/callback", base.trim_end_matches('/')))
}

/// Pure core. A `public_url` pins the URI (SEC F-03): `Host` and
/// `X-Forwarded-*` are then ignored. Without it, X-Forwarded-Proto/-Host
/// count only from a trusted proxy (S23): otherwise any client picks the
/// redirect_uri host, and the IdP (if it allows that URI) sends the
/// authorization code there.
fn build_callback_uri_with(
    public_url: Option<&str>,
    headers: &HeaderMap,
    trust_proxy: bool,
) -> String {
    if let Some(uri) = pinned_callback_uri(public_url) {
        return uri;
    }
    let fwd = |name: &str| {
        trust_proxy
            .then(|| headers.get(name))
            .flatten()
            .and_then(|v| v.to_str().ok())
            .map(|v| v.split(',').next().unwrap_or(v).trim())
    };
    let host = fwd("x-forwarded-host")
        .or_else(|| headers.get(header::HOST).and_then(|v| v.to_str().ok()))
        .unwrap_or("localhost");

    let scheme = fwd("x-forwarded-proto").unwrap_or_else(|| {
        if host.starts_with("localhost") || host.starts_with("127.0.0.1") {
            "http"
        } else {
            "https"
        }
    });

    format!("{}://{}/_/api/admin/oauth/callback", scheme, host)
}

/// Rebuild the ExternalAuthManager from current ConfigDb state.
///
/// Fallible on purpose: if `load_auth_providers()` fails we must NOT proceed to
/// `rebuild(&[])` (which would silently wipe every live provider) and must NOT
/// bump the version counter (which would falsely signal a successful publish to
/// `ext_auth` pollers of `GET /_/api/admin/versions`). Callers propagate the error so
/// a provider mutation whose rebuild failed surfaces a 500 instead of a lying
/// 2xx — mirroring how `rebuild_iam_index` errors propagate.
pub(super) async fn rebuild_external_auth(state: &Arc<AdminState>) -> Result<(), AdminError> {
    let Some(config_db) = &state.config_db else {
        return Ok(());
    };
    let discovery = {
        let db = config_db.lock().await;
        publish_provider_set(state, &db)?
    };
    if let Some(discovery) = discovery {
        discovery.run().await;
    }
    Ok(())
}

/// Make the provider set in `db` live (no network I/O). The caller holds
/// the DB lock, so a provider disabled in the DB stops at once. The
/// returned discovery is network I/O: run it after every lock is released
/// (under the config write guard it stalled every LIST).
pub(super) fn publish_provider_set(
    state: &AdminState,
    db: &crate::config_db::ConfigDb,
) -> Result<Option<ProviderDiscovery>, AdminError> {
    let Some(ext_auth) = &state.external_auth else {
        return Ok(None);
    };
    let providers = db.load_auth_providers().inspect_err(|e| {
        tracing::error!("publish_provider_set: load_auth_providers failed: {e}");
    })?;
    ext_auth.rebuild(&providers);
    Ok(Some(ProviderDiscovery(ext_auth.clone())))
}

/// THE sign-in gate of the handlers, under the held DB lock: the current row
/// of `name` and the `loaded` provider pass [`admit_sign_in`], or the
/// sign-in fails closed. A provider set that does not match the row is
/// republished (a republish ends every pending flow); the caller runs the
/// returned discovery after the lock is released.
fn gate_sign_in(
    state: &AdminState,
    db: &crate::config_db::ConfigDb,
    name: &str,
    loaded: Option<&crate::iam::external_auth::oidc::OidcProvider>,
) -> Result<AuthProviderConfig, (SignInFailure, Option<ProviderDiscovery>)> {
    let row = db.get_auth_provider_by_name(name).map_err(|e| {
        tracing::error!("Sign-in through provider '{name}': cannot read its row: {e}");
        (SignInFailure::ServerError, None)
    })?;
    match crate::iam::external_auth::admit_sign_in(row.as_ref(), loaded) {
        Ok(admitted) => Ok(admitted.clone()),
        Err(blocked) => {
            tracing::warn!("Sign-in through provider '{name}' refused: {blocked}");
            // `loaded` may be older than the set (a rebuild during the token
            // exchange): reload only when the set itself differs from the row.
            let current = state
                .external_auth
                .as_ref()
                .and_then(|e| e.get_provider(name));
            let set_differs = blocked == SignInBlocked::Stale
                && crate::iam::external_auth::admit_sign_in(row.as_ref(), current.as_deref())
                    .is_err();
            let discovery = if set_differs {
                publish_provider_set(state, db).ok().flatten()
            } else {
                None
            };
            Err((SignInFailure::NotSetUp, discovery))
        }
    }
}

/// The OIDC discovery of a published provider set, started in the
/// background (never awaited: a hanging identity provider must not stall the
/// write), and then the version bump.
#[must_use = "run the discovery after the locks are released"]
pub(crate) struct ProviderDiscovery(Arc<crate::iam::external_auth::ExternalAuthManager>);

impl ProviderDiscovery {
    pub(crate) async fn run(self) {
        self.0.spawn_discovery();
        // Bump AFTER the rebuilt provider set is live, so a version observer
        // never sees the new number before the new state. The discovery task
        // bumps again when a provider is discovered.
        bump_ext_auth_version();
    }
}

/// Pure: a callback continues only on the provider row its flow started with.
fn same_provider_row(started: Option<&str>, live: Option<&str>) -> bool {
    started.is_some() && started == live
}

/// Themed HTML error page for OAuth callback errors.
/// Why the OAuth flow did not sign the browser in. One plain sentence per
/// class; the provider's or the library's detail stays in the log.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SignInFailure {
    /// The provider refused the sign-in or the code (an `error` answer, a failed exchange).
    ProviderRefused,
    /// The callback has no code or no state.
    IncompleteAnswer,
    /// The state cookie of this browser does not match the callback.
    OtherBrowser,
    /// The state is unknown, used or expired.
    StateExpired,
    /// The ID token fails validation (audience, issuer, expiry, nonce, signature).
    InvalidAnswer,
    /// The provider does not answer.
    ProviderUnreachable,
    /// The provider's discovery has not finished yet.
    ProviderNotReady,
    /// External sign-in or this provider is not set up.
    NotSetUp,
    EmailNotVerified,
    /// The provider sent no email address, and the provider requires a verified one.
    NoEmail,
    AccountDisabled,
    /// No mapping rule allows this account (audited as `external_login_refused`).
    NoAccess,
    /// The proxy failed on its side (database).
    ServerError,
    /// The IAM database is not confirmed yet (config sync).
    CredentialStoreNotReady,
    /// The session store is full (`sessions_full`).
    SessionsFull,
    /// An IAM change (a merge, split or restore) moved the user between the read and the session.
    IamChanged,
    /// Another user holds the identity or the name that this sign-in creates.
    IdentityHeld,
}

impl SignInFailure {
    /// Pure: the class of a provider error.
    fn of(e: &ExternalAuthError) -> Self {
        match e {
            ExternalAuthError::InvalidState => Self::StateExpired,
            ExternalAuthError::TokenValidationFailed(_)
            | ExternalAuthError::UnknownSigningKey(_) => Self::InvalidAnswer,
            ExternalAuthError::TokenExchangeFailed(_) => Self::ProviderRefused,
            ExternalAuthError::DiscoveryFailed(_)
            | ExternalAuthError::DiscoveryUnreachable(_)
            | ExternalAuthError::HttpError(_) => Self::ProviderUnreachable,
            ExternalAuthError::DiscoveryPending(_) => Self::ProviderNotReady,
            ExternalAuthError::ProviderNotFound(_) | ExternalAuthError::ConfigError(_) => {
                Self::NotSetUp
            }
            ExternalAuthError::EmailNotVerified => Self::EmailNotVerified,
            ExternalAuthError::UserDisabled => Self::AccountDisabled,
        }
    }

    /// Pure: the status. A failed sign-in is `400`, not `401`: a `401`
    /// needs a `WWW-Authenticate` challenge, and a browser redirect has none.
    fn status(self) -> StatusCode {
        match self {
            Self::AccountDisabled | Self::NoAccess => StatusCode::FORBIDDEN,
            Self::IdentityHeld => StatusCode::CONFLICT,
            Self::ProviderUnreachable => StatusCode::BAD_GATEWAY,
            Self::ProviderNotReady | Self::CredentialStoreNotReady | Self::SessionsFull => {
                StatusCode::SERVICE_UNAVAILABLE
            }
            Self::ServerError => StatusCode::INTERNAL_SERVER_ERROR,
            _ => StatusCode::BAD_REQUEST,
        }
    }

    /// Pure: the heading and the one sentence of the page.
    fn words(self) -> (&'static str, &'static str) {
        match self {
            Self::ProviderRefused => ("Sign-In Failed", "The sign-in provider did not accept the sign-in. Sign in again. If it fails again, ask your administrator to check the provider settings."),
            Self::IncompleteAnswer => ("Sign-In Failed", "The sign-in provider's answer was not complete. Start the sign-in again."),
            Self::OtherBrowser => ("Sign-In Failed", "The sign-in was started in another browser or tab. Start the sign-in again in this browser."),
            Self::StateExpired => ("Sign-In Failed", "The sign-in took too long or was already used. Start the sign-in again."),
            Self::InvalidAnswer => ("Sign-In Failed", "The sign-in provider's answer was not valid. Sign in again. If it fails again, ask your administrator to check the provider settings."),
            Self::ProviderUnreachable => ("Sign-In Failed", "The proxy cannot reach the sign-in provider. Try again later. If it fails again, ask your administrator to check the provider settings."),
            Self::ProviderNotReady => ("Sign-In Not Ready", "The sign-in provider is not ready yet. Try again in a few seconds."),
            Self::NotSetUp => ("Sign-In Not Available", "This sign-in provider is not available. Ask your administrator."),
            Self::EmailNotVerified => ("Sign-In Failed", "The sign-in provider did not confirm your email address. Confirm it at the provider, then sign in again."),
            Self::NoEmail => ("Sign-In Failed", "The sign-in provider sent no email address for this account. Ask your administrator to check the provider settings."),
            Self::AccountDisabled => ("Account Disabled", "Your account is disabled. Ask your administrator."),
            Self::NoAccess => ("Access Denied", "This account has no access to this proxy. Sign in with an account that an administrator allows."),
            Self::ServerError => ("Sign-In Failed", "The proxy cannot sign you in now. Try again later. If it fails again, ask your administrator."),
            Self::CredentialStoreNotReady => ("Sign-In Not Ready", "The proxy is not ready to sign you in yet. Try again in a few seconds."),
            Self::SessionsFull => ("Sign-In Not Available", "The proxy has the largest number of open sessions that it keeps. Try again when other users sign out."),
            Self::IamChanged => ("Sign-In Failed", "The users of the proxy changed while you signed in. Sign in again."),
            Self::IdentityHeld => ("Sign-In Failed", "Another user of the proxy holds the name or the identity of this account. Ask your administrator."),
        }
    }

    /// Pure: the `Retry-After` seconds of a `503`.
    fn retry_after(self) -> Option<u64> {
        match self {
            Self::ProviderNotReady | Self::CredentialStoreNotReady => Some(5),
            Self::SessionsFull => Some(60),
            _ => None,
        }
    }
}

/// THE page of an OAuth failure: never kept by a cache (the callback URL
/// holds the code).
fn themed_page(status: StatusCode, title: &str, message: &str) -> Response {
    (
        status,
        [(header::CACHE_CONTROL, "no-store")],
        axum::response::Html(crate::api::error_page::themed_error_html(title, message)),
    )
        .into_response()
}

/// The page of a failure class: its status and its one sentence.
fn failure_page(failure: SignInFailure) -> Response {
    let (title, sentence) = failure.words();
    let mut response = themed_page(failure.status(), title, sentence);
    if let Some(secs) = failure.retry_after() {
        response
            .headers_mut()
            .insert(header::RETRY_AFTER, axum::http::HeaderValue::from(secs));
    }
    response
}

/// A failed callback: the page, and a `login_failed` entry with the shape
/// of a wrong password (no user, the provider as target, no code or token).
fn callback_failed(
    failure: SignInFailure,
    provider: Option<&str>,
    headers: &axum::http::HeaderMap,
) -> Response {
    audit_log_traffic(
        "login_failed",
        "",
        provider.unwrap_or("oauth_callback"),
        headers,
    );
    failure_page(failure)
}

/// An unmatched external login is traffic: any account at a public IdP can
/// repeat it. The email stays as the user.
fn audit_login_refused(email: &str, provider: &str, headers: &axum::http::HeaderMap) {
    audit_log_traffic("external_login_refused", email, provider, headers);
}

/// A first login (no linked identity yet) creates a user only when a group
/// mapping rule matches it, or when the provider's `extra_config` sets
/// `provision_unmapped: true`. Otherwise any account at the IdP (any Google
/// account, for a Google provider) would get a user row.
fn first_login_allowed(
    rule_groups: &[i64],
    extra_config: &crate::iam::external_auth::settings::ProviderSettings,
) -> bool {
    !rule_groups.is_empty() || extra_config.provision_unmapped()
}

/// Merge rule-evaluated groups into existing memberships, preserving manual assignments.
/// Returns the union of `existing` and `rule_groups` (order-preserving, no duplicates).
fn merge_group_memberships(existing: Vec<i64>, rule_groups: &[i64]) -> Vec<i64> {
    // Track membership in a HashSet so each `rule_groups` lookup is O(1)
    // instead of O(n) `Vec::contains`, while still pushing onto `merged`
    // to keep the documented order-preserving contract.
    let mut seen: std::collections::HashSet<i64> = existing.iter().copied().collect();
    let mut merged = existing;
    for gid in rule_groups {
        if seen.insert(*gid) {
            merged.push(*gid);
        }
    }
    merged
}

/// The groups of `merged` that `before` does not hold.
fn added_groups(before: &[i64], merged: &[i64]) -> Vec<i64> {
    let added = merged.iter().filter(|g| !before.contains(g));
    added.copied().collect()
}

/// The `add_member` audit lines of the groups that mapping rules gave to users
/// (`(user, groups)`): one user load for each group.
fn mapped_member_lines(
    db: &crate::config_db::ConfigDb,
    gained: &[(i64, Vec<i64>)],
) -> Vec<(&'static str, String)> {
    let mut by_group = std::collections::BTreeMap::<i64, Vec<i64>>::new();
    for (user, groups) in gained {
        for group in groups {
            by_group.entry(*group).or_default().push(*user);
        }
    }
    by_group
        .iter()
        .flat_map(|(group, users)| super::groups::member_audit_lines(db, *group, users, &[]))
        .collect()
}

fn symmetric_diff_count(a: &[i64], b: &[i64]) -> usize {
    let in_a_not_b = a.iter().filter(|x| !b.contains(x)).count();
    let in_b_not_a = b.iter().filter(|x| !a.contains(x)).count();
    in_a_not_b + in_b_not_a
}

/// Audit label of a mapping rule (rules have no name): what it matches and
/// the group it grants.
fn rule_target(
    db: &crate::config_db::ConfigDb,
    rule: &crate::config_db::auth_providers::GroupMappingRule,
) -> String {
    format!(
        "rule {}: {} {} -> group {}",
        rule.id,
        rule.match_type,
        rule.match_value,
        super::groups::group_target(db, rule.group_id)
    )
}

#[cfg(test)]
mod tests {
    use super::{
        extract_oauth_state_cookie, failure_page, first_login_allowed, oauth_state_clear_cookie,
        oauth_state_cookie, sanitize_next_param, validate_mapping_rule, validate_match_type,
        ExternalAuthError, SignInFailure,
    };
    use axum::http::HeaderMap;
    use axum::http::{header, StatusCode};
    use std::sync::Arc;

    /// A provider deleted and made again under its name (here, or by a peer
    /// through the sync) is another row: a flow that started on the old row stops.
    #[test]
    fn an_oidc_callback_after_a_provider_rename_is_refused() {
        use crate::config_db::auth_providers::CreateAuthProviderRequest;
        let db = crate::config_db::ConfigDb::in_memory("uid-test").unwrap();
        let req: CreateAuthProviderRequest = serde_json::from_value(serde_json::json!({
            "name": "corp", "provider_type": "oidc", "client_id": "c",
            "client_secret": "s", "issuer_url": "https://id.example.com",
        }))
        .unwrap();
        let row = db.create_auth_provider(&req).unwrap();
        let started = db.provider_uid("corp").unwrap();
        assert!(super::same_provider_row(
            started.as_deref(),
            db.provider_uid("corp").unwrap().as_deref()
        ));
        db.delete_auth_provider(&crate::api::admin::row_version::CheckedDelete::for_tests(
            row.id,
        ))
        .unwrap();
        assert!(!super::same_provider_row(started.as_deref(), None));
        db.create_auth_provider(&req).unwrap();
        let live = db.provider_uid("corp").unwrap();
        assert!(live.is_some() && live != started);
        assert!(!super::same_provider_row(
            started.as_deref(),
            live.as_deref()
        ));
        assert!(!super::same_provider_row(None, live.as_deref()));
        assert!(!super::same_provider_row(None, None));
    }

    #[test]
    fn added_groups_are_the_merged_groups_the_user_did_not_hold() {
        assert_eq!(super::added_groups(&[1, 2], &[1, 2, 3, 4]), vec![3, 4]);
        assert_eq!(super::added_groups(&[1, 2], &[2, 1]), Vec::<i64>::new());
        assert_eq!(super::added_groups(&[], &[7]), vec![7]);
    }

    #[test]
    fn mapped_member_lines_name_each_user_and_group() {
        let db = crate::config_db::ConfigDb::in_memory("test").unwrap();
        let alice = db
            .test_iam()
            .create_user("alice", "AK1", "s1", true, &[])
            .unwrap();
        let bob = db
            .test_iam()
            .create_user("bob", "AK2", "s2", true, &[])
            .unwrap();
        let eng = db
            .test_iam()
            .create_group("Engineering", "", &[])
            .unwrap()
            .0;
        let ops = db.test_iam().create_group("Ops", "", &[]).unwrap().0;
        let lines = super::mapped_member_lines(
            &db,
            &[(alice.id, vec![eng.id, ops.id]), (bob.id, vec![eng.id])],
        );
        let line = |user: &str, uid: i64, group: &str, gid: i64| {
            (
                "add_member",
                format!("user {user} (id {uid}) to group {group} (id {gid})"),
            )
        };
        assert_eq!(
            lines,
            vec![
                line("alice", alice.id, "Engineering", eng.id),
                line("bob", bob.id, "Engineering", eng.id),
                line("alice", alice.id, "Ops", ops.id),
            ]
        );
        assert!(super::mapped_member_lines(&db, &[]).is_empty());
    }

    #[tokio::test]
    async fn the_callback_shows_a_plain_page_for_a_provider_refusal() {
        use axum::response::IntoResponse;
        let dir = tempfile::tempdir().unwrap();
        let state = crate::api::admin::AdminState::for_tests(dir.path()).await;
        let query = super::OAuthCallbackQuery {
            code: None,
            state: None,
            error: Some("access_denied".into()),
            error_description: Some("the user said no".into()),
        };
        let response = super::oauth_callback(
            axum::extract::State(state),
            crate::api::admin::extract::PeerInfo(None),
            crate::api::admin::extract::RedirectQuery(query),
            HeaderMap::new(),
        )
        .await
        .into_response();
        let status = response.status();
        let body = axum::body::to_bytes(response.into_body(), 1 << 20)
            .await
            .unwrap();
        let body = String::from_utf8_lossy(&body);
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert!(
            body.contains("The sign-in provider did not accept the sign-in."),
            "{body}"
        );
        assert!(
            !body.contains("access_denied") && !body.contains("the user said no"),
            "{body}"
        );
    }

    /// External sign-in not set up at all: the plain page, never JSON.
    #[tokio::test]
    async fn authorize_without_external_auth_answers_the_plain_page() {
        use axum::response::IntoResponse;
        let dir = tempfile::tempdir().unwrap();
        let state = crate::api::admin::AdminState::for_tests(dir.path()).await;
        let response = super::oauth_authorize(
            axum::extract::State(state),
            crate::api::admin::extract::PeerInfo(None),
            crate::api::admin::extract::AdminPath("corp".to_string()),
            crate::api::admin::extract::AdminQuery(super::OAuthAuthorizeQuery { next: None }),
            HeaderMap::new(),
        )
        .await
        .into_response();
        let html = response.headers()[header::CONTENT_TYPE]
            .to_str()
            .unwrap()
            .starts_with("text/html");
        let body = axum::body::to_bytes(response.into_body(), 1 << 20)
            .await
            .unwrap();
        assert!(html, "{}", String::from_utf8_lossy(&body));
        assert!(String::from_utf8_lossy(&body).contains("This sign-in provider is not available."));
    }

    /// A row that changed while a callback was in flight refuses the
    /// callback; a provider set that already matches the row is not reloaded.
    #[tokio::test]
    async fn the_gate_reloads_only_a_provider_set_that_differs_from_the_row() {
        use crate::api::admin::row_version::CheckedRow;
        use crate::config_db::auth_providers::{
            CreateAuthProviderRequest, UpdateAuthProviderRequest,
        };
        let dir = tempfile::tempdir().unwrap();
        let mut state = crate::api::admin::AdminState::for_tests(dir.path()).await;
        let ext = Arc::new(crate::iam::external_auth::ExternalAuthManager::new(
            Default::default(),
        ));
        Arc::get_mut(&mut state).unwrap().external_auth = Some(ext.clone());
        let db = crate::config_db::ConfigDb::in_memory("gate-test").unwrap();
        let req: CreateAuthProviderRequest = serde_json::from_value(serde_json::json!({
            "name": "corp", "provider_type": "oidc", "client_id": "c",
            "client_secret": "s", "issuer_url": "https://id.example.com",
        }))
        .unwrap();
        let row = db.create_auth_provider(&req).unwrap();
        ext.rebuild(&db.load_auth_providers().unwrap());
        let in_flight = ext.get_provider("corp").unwrap();
        let update: UpdateAuthProviderRequest =
            serde_json::from_value(serde_json::json!({ "scopes": "openid" })).unwrap();
        db.update_auth_provider(&CheckedRow::for_tests(row.id), &update)
            .unwrap();

        // The admin write rebuilt the set: the callback fails, nothing reloads.
        ext.rebuild(&db.load_auth_providers().unwrap());
        let current = ext.get_provider("corp").unwrap();
        let refused = super::gate_sign_in(&state, &db, "corp", Some(&in_flight));
        assert!(matches!(refused, Err((SignInFailure::NotSetUp, None))));
        assert!(Arc::ptr_eq(&current, &ext.get_provider("corp").unwrap()));

        // A write that skipped the rebuild: the gate reloads the set.
        db.update_auth_provider(
            &CheckedRow::for_tests(row.id),
            &serde_json::from_value(serde_json::json!({ "scopes": "openid email" })).unwrap(),
        )
        .unwrap();
        let stale = ext.get_provider("corp").unwrap();
        let refused = super::gate_sign_in(&state, &db, "corp", Some(&stale));
        assert!(matches!(refused, Err((SignInFailure::NotSetUp, Some(_)))));
        let reloaded = ext.get_provider("corp").unwrap();
        assert!(!Arc::ptr_eq(&stale, &reloaded));
        assert_eq!(reloaded.scopes, "openid email");
    }

    #[test]
    fn an_unmatched_external_login_is_traffic_with_the_email() {
        use crate::audit::{audit_log, recent_audit, ring_limit, AuditClass};
        let h = HeaderMap::new();
        audit_log("ext_refused_record", "admin", "kept", &h, "", "");
        for _ in 0..ring_limit() / 2 + 3 {
            super::audit_login_refused("eve@idp.example", "ext-refused-provider", &h);
        }
        let all = recent_audit(ring_limit());
        let refused = all
            .iter()
            .find(|e| e.action == "external_login_refused" && e.target == "ext-refused-provider")
            .expect("in the ring");
        assert_eq!(refused.class, AuditClass::Traffic);
        assert_eq!(refused.user, "eve@idp.example");
        assert!(all
            .iter()
            .any(|e| e.action == "ext_refused_record" && e.class == AuditClass::Record));
    }

    /// Every provider error maps to a class; every class has one plain
    /// sentence and a status that is not 200.
    #[test]
    fn every_sign_in_failure_has_a_plain_sentence_and_a_failure_status() {
        use ExternalAuthError as E;
        let s = || "x".to_string();
        let table = [
            (E::ProviderNotFound(s()), SignInFailure::NotSetUp),
            (E::InvalidState, SignInFailure::StateExpired),
            (E::DiscoveryFailed(s()), SignInFailure::ProviderUnreachable),
            (
                E::DiscoveryUnreachable(s()),
                SignInFailure::ProviderUnreachable,
            ),
            (E::DiscoveryPending(s()), SignInFailure::ProviderNotReady),
            (E::TokenExchangeFailed(s()), SignInFailure::ProviderRefused),
            (
                E::TokenValidationFailed("InvalidAudience".into()),
                SignInFailure::InvalidAnswer,
            ),
            (
                E::TokenValidationFailed("ExpiredSignature".into()),
                SignInFailure::InvalidAnswer,
            ),
            (
                E::TokenValidationFailed("Nonce mismatch".into()),
                SignInFailure::InvalidAnswer,
            ),
            (
                E::TokenValidationFailed("InvalidIssuer".into()),
                SignInFailure::InvalidAnswer,
            ),
            (E::UnknownSigningKey(s()), SignInFailure::InvalidAnswer),
            (E::EmailNotVerified, SignInFailure::EmailNotVerified),
            (E::UserDisabled, SignInFailure::AccountDisabled),
            (E::HttpError(s()), SignInFailure::ProviderUnreachable),
            (E::ConfigError(s()), SignInFailure::NotSetUp),
        ];
        for (e, class) in &table {
            assert_eq!(SignInFailure::of(e), *class, "{e}");
        }
        let classes = [
            SignInFailure::ProviderRefused,
            SignInFailure::IncompleteAnswer,
            SignInFailure::OtherBrowser,
            SignInFailure::StateExpired,
            SignInFailure::InvalidAnswer,
            SignInFailure::ProviderUnreachable,
            SignInFailure::ProviderNotReady,
            SignInFailure::NotSetUp,
            SignInFailure::EmailNotVerified,
            SignInFailure::NoEmail,
            SignInFailure::AccountDisabled,
            SignInFailure::NoAccess,
            SignInFailure::ServerError,
            SignInFailure::CredentialStoreNotReady,
            SignInFailure::SessionsFull,
            SignInFailure::IamChanged,
        ];
        for class in classes {
            let (title, sentence) = class.words();
            assert!(!title.is_empty() && sentence.ends_with('.'), "{class:?}");
            for raw in [
                "Invalid",
                "Signature",
                "token",
                "JWKS",
                "exchange",
                "Nonce",
                "OAuth",
                "OIDC",
                "state",
            ] {
                assert!(!sentence.contains(raw), "{class:?}: {raw} in {sentence}");
            }
            let page = failure_page(class);
            assert_ne!(page.status(), StatusCode::OK, "{class:?}");
            assert_eq!(
                page.headers()[header::CACHE_CONTROL],
                "no-store",
                "{class:?}"
            );
            let retry = page.headers().contains_key(header::RETRY_AFTER);
            let unavailable = page.status() == StatusCode::SERVICE_UNAVAILABLE;
            assert_eq!(
                retry, unavailable,
                "{class:?}: Retry-After on every 503 only"
            );
        }
    }

    /// Every refused callback counts toward the lockout; the lockout page is
    /// never kept and writes no audit entry.
    #[tokio::test]
    async fn every_failed_callback_counts_toward_the_lockout() {
        use crate::audit::{recent_audit, ring_limit};
        use axum::response::IntoResponse;
        let cases = [
            ("refused", Some("access_denied"), Some("c"), Some("s")),
            ("no-code", None, None, Some("s")),
            ("no-state", None, Some("c"), None),
        ];
        for (name, error, code, st) in cases {
            let dir = tempfile::tempdir().unwrap();
            let mut state = crate::api::admin::AdminState::for_tests(dir.path()).await;
            std::sync::Arc::get_mut(&mut state).unwrap().rate_limiter =
                crate::rate_limiter::RateLimiter::new(
                    1,
                    std::time::Duration::from_secs(300),
                    std::time::Duration::from_secs(600),
                );
            let ua = format!("lockout-test-{name}");
            let mut headers = HeaderMap::new();
            headers.insert(header::USER_AGENT, ua.parse().unwrap());
            let call = || {
                let query = super::OAuthCallbackQuery {
                    code: code.map(String::from),
                    state: st.map(String::from),
                    error: error.map(String::from),
                    error_description: None,
                };
                super::oauth_callback(
                    axum::extract::State(state.clone()),
                    crate::api::admin::extract::PeerInfo(None),
                    crate::api::admin::extract::RedirectQuery(query),
                    headers.clone(),
                )
            };
            let first = call().await.into_response();
            assert_eq!(first.status(), StatusCode::BAD_REQUEST, "{name}");
            let second = call().await.into_response();
            assert_eq!(second.status(), StatusCode::TOO_MANY_REQUESTS, "{name}");
            assert_eq!(
                second.headers()[header::CACHE_CONTROL],
                "no-store",
                "{name}"
            );
            assert!(second.headers().contains_key(header::RETRY_AFTER), "{name}");
            let body = axum::body::to_bytes(second.into_body(), 1 << 20)
                .await
                .unwrap();
            assert!(
                String::from_utf8_lossy(&body).contains("Too many failed sign-in attempts"),
                "{name}"
            );
            let audited = recent_audit(ring_limit())
                .into_iter()
                .filter(|e| e.action == "login_failed" && e.ua == ua)
                .count();
            assert_eq!(audited, 1, "{name}: the lockout writes no entry");
        }
    }

    /// A failed callback is audited as a wrong password is: `login_failed`
    /// traffic, no user, the provider as target.
    #[test]
    fn a_failed_callback_is_audited_like_a_wrong_password() {
        use crate::audit::{recent_audit, ring_limit, AuditClass};
        let page = super::callback_failed(
            SignInFailure::InvalidAnswer,
            Some("callback-audit-provider"),
            &HeaderMap::new(),
        );
        assert_eq!(page.status(), StatusCode::BAD_REQUEST);
        let entry = recent_audit(ring_limit())
            .into_iter()
            .find(|e| e.action == "login_failed" && e.target == "callback-audit-provider")
            .expect("in the ring");
        assert_eq!(entry.class, AuditClass::Traffic);
        assert_eq!(entry.user, "");
    }

    /// An edit that names no `extra_config` (a disable) passes on a row whose
    /// stored settings are refused, and the row stays refused. A move of the
    /// issuer needs new settings; new settings are checked as usual.
    #[test]
    fn an_edit_without_settings_passes_on_a_refused_row() {
        use crate::config_db::auth_providers::{AuthProviderConfig, UpdateAuthProviderRequest};
        use crate::iam::external_auth::settings::ProviderSettings;
        let row: AuthProviderConfig = serde_json::from_value(serde_json::json!({
            "id": 1, "name": "corp", "provider_type": "oidc", "enabled": true, "priority": 0,
            "client_id": "c", "issuer_url": "https://accounts.google.com",
            "scopes": "openid", "created_at": "", "updated_at": "",
        }))
        .unwrap();
        let row = AuthProviderConfig {
            extra_config: Some(ProviderSettings::from_stored(
                r#"{"allowed_domains":["a.example"]}"#,
            )),
            ..row
        };
        let body = |v: serde_json::Value| -> UpdateAuthProviderRequest {
            serde_json::from_value(v).unwrap()
        };
        super::check_provider_update(&row, &body(serde_json::json!({"enabled": false}))).unwrap();
        super::check_provider_update(
            &row,
            &body(serde_json::json!({"issuer_url": "https://accounts.google.com"})),
        )
        .unwrap();
        let e = super::check_provider_update(
            &row,
            &body(serde_json::json!({"issuer_url": "https://login.example.org"})),
        )
        .unwrap_err();
        assert!(e.contains("allowed_domains"), "{e}");
        super::check_provider_update(&row, &body(serde_json::json!({"extra_config": {}}))).unwrap();
    }

    #[test]
    fn a_first_login_needs_a_matching_rule_or_the_opt_in() {
        use crate::iam::external_auth::settings::ProviderSettings;
        use serde_json::json;
        let none = ProviderSettings::default();
        assert!(!first_login_allowed(&[], &none), "unmapped is refused");
        assert!(!first_login_allowed(
            &[],
            &ProviderSettings::of(json!({"provision_unmapped": false}))
        ));
        // Stored settings that are refused are no opt-in.
        assert!(!first_login_allowed(
            &[],
            &ProviderSettings::from_stored(r#"{"provision_unmapped": true, "x": 1}"#)
        ));
        assert!(first_login_allowed(
            &[],
            &ProviderSettings::of(json!({"provision_unmapped": true}))
        ));
        assert!(first_login_allowed(&[3], &none), "a matching rule admits");
    }

    /// R32-3: what both Delete Rule dialogs say. A rule gates a first sign-in and adds groups;
    /// deleting it removes no person and no group, and a new person is refused unless the provider opts in.
    #[test]
    fn deleting_a_rule_keeps_returning_people_and_their_groups() {
        use crate::api::admin::row_version::CheckedRow;
        use crate::config_db::auth_providers::{
            CreateAuthProviderRequest, CreateMappingRuleRequest,
        };
        use crate::iam::external_auth::{
            mapping, settings::ProviderSettings, types::ExternalIdentityInfo,
        };
        let db = crate::config_db::ConfigDb::in_memory("rule-delete").unwrap();
        let eng = db
            .test_iam()
            .create_group("Engineering", "", &[])
            .unwrap()
            .0;
        let req: CreateAuthProviderRequest = serde_json::from_value(serde_json::json!({
            "name": "corp", "provider_type": "oidc", "client_id": "c",
            "client_secret": "s", "issuer_url": "https://id.example.com",
        }))
        .unwrap();
        let provider = db.create_auth_provider(&req).unwrap();
        let rule = db
            .test_iam()
            .create_group_mapping_rule(&CreateMappingRuleRequest {
                provider_id: None,
                priority: 0,
                match_type: "email_domain".into(),
                match_field: "email".into(),
                match_value: "x.io".into(),
                group_id: eng.id,
            })
            .unwrap();
        let person = |sub: &str, email: &str| ExternalIdentityInfo {
            subject: sub.into(),
            email: Some(email.into()),
            email_verified: true,
            name: None,
            groups: vec![],
            raw_claims: serde_json::json!({"email": email}),
        };
        let alice = person("sub-alice", "alice@x.io");

        // First sign-in of alice: the rule admits her and gives the group.
        let groups = mapping::evaluate_mappings(
            &db.load_group_mapping_rules().unwrap(),
            &alice,
            provider.id,
        );
        assert_eq!(groups, vec![eng.id]);
        assert!(first_login_allowed(&groups, &ProviderSettings::default()));
        let (user, _) = db
            .test_iam()
            .provision_external_user(
                "alice",
                "AKA",
                "sa",
                &crate::config_db::auth_providers::SignInSubject::validated_by(
                    &provider,
                    "sub-alice",
                )
                .unwrap(),
                Some("alice@x.io"),
                None,
                None,
                true,
            )
            .unwrap();
        let merged =
            super::merge_group_memberships(db.get_user_group_ids(user.id).unwrap(), &groups);
        db.test_iam()
            .add_sign_in_memberships(user.id, &merged)
            .unwrap();

        // The rule goes away: no membership and no identity changes.
        db.test_iam()
            .delete_group_mapping_rule(&CheckedRow::for_tests(rule.id))
            .unwrap();
        assert!(db.load_group_mapping_rules().unwrap().is_empty());
        assert_eq!(
            db.get_user_group_ids(user.id).unwrap(),
            vec![eng.id],
            "the group stays"
        );

        // Alice signs in again: her identity is found (no rule check), her user is enabled,
        // no rule matches, and the merge keeps her group.
        assert!(db
            .find_link_for_tests(provider.id, "sub-alice")
            .unwrap()
            .is_some());
        assert!(db.get_user_by_id(user.id).unwrap().enabled);
        let none = mapping::evaluate_mappings(
            &db.load_group_mapping_rules().unwrap(),
            &alice,
            provider.id,
        );
        assert!(none.is_empty());
        assert_eq!(
            super::merge_group_memberships(vec![eng.id], &none),
            vec![eng.id]
        );

        // Bob is new and matched only that rule: refused, unless the provider lets in unmapped people, and he gets no group.
        let bob = person("sub-bob", "bob@x.io");
        assert!(db
            .find_link_for_tests(provider.id, "sub-bob")
            .unwrap()
            .is_none());
        let bob_groups =
            mapping::evaluate_mappings(&db.load_group_mapping_rules().unwrap(), &bob, provider.id);
        assert!(!first_login_allowed(
            &bob_groups,
            &ProviderSettings::default()
        ));
        let open = ProviderSettings::of(serde_json::json!({"provision_unmapped": true}));
        assert!(first_login_allowed(&bob_groups, &open));
        assert!(super::merge_group_memberships(vec![], &bob_groups).is_empty());
    }

    #[test]
    fn validate_match_type_accepts_known_kinds() {
        for t in [
            "email_exact",
            "email_domain",
            "email_glob",
            "email_regex",
            "claim_value",
        ] {
            assert!(validate_match_type(t).is_ok(), "{t} should be valid");
        }
    }

    #[test]
    fn validate_match_type_rejects_unknown() {
        assert!(validate_match_type("").is_err());
        assert!(validate_match_type("email").is_err());
        assert!(validate_match_type("EMAIL_EXACT").is_err()); // case-sensitive
        assert!(validate_match_type("claim").is_err());
    }

    #[test]
    fn validate_mapping_rule_non_regex_ignores_value() {
        // For non-regex types the value is opaque — anything goes.
        assert!(validate_mapping_rule("email_exact", "a@b.com").is_ok());
        assert!(validate_mapping_rule("email_domain", "(((").is_ok());
        assert!(validate_mapping_rule("claim_value", "[not a regex").is_ok());
    }

    #[test]
    fn validate_mapping_rule_regex_must_compile() {
        assert!(validate_mapping_rule("email_regex", r"^.+@example\.com$").is_ok());
        assert!(validate_mapping_rule("email_regex", r".+@a\.com|.+@b\.com").is_ok());
        // Unbalanced group → compile failure → Err.
        assert!(validate_mapping_rule("email_regex", "(((").is_err());
        assert!(validate_mapping_rule("email_regex", "[a-").is_err());
        // Compiles only once wrapped: it would match every address.
        assert!(validate_mapping_rule("email_regex", "a)|(.*").is_err());
    }

    #[test]
    fn validate_mapping_rule_rejects_bad_type() {
        assert!(validate_mapping_rule("nope", "x").is_err());
    }

    #[test]
    fn accepts_safe_local_paths() {
        assert_eq!(
            sanitize_next_param("/_/admin/configuration"),
            Some("/_/admin/configuration".to_string())
        );
        assert_eq!(
            sanitize_next_param("/_/browse?prefix=foo/bar"),
            Some("/_/browse?prefix=foo/bar".to_string())
        );
        // Trim is applied.
        assert_eq!(
            sanitize_next_param("  /_/admin  "),
            Some("/_/admin".to_string())
        );
    }

    #[test]
    fn rejects_open_redirect_attempts() {
        // External URL.
        assert_eq!(sanitize_next_param("https://evil.example.com/"), None);
        // Protocol-relative URL.
        assert_eq!(sanitize_next_param("//evil.example.com/"), None);
        // Backslash-trick.
        assert_eq!(sanitize_next_param("/_/\\evil.com"), None);
        // Wrong prefix.
        assert_eq!(sanitize_next_param("/admin/x"), None);
        // Empty.
        assert_eq!(sanitize_next_param(""), None);
    }

    /// E-P0-1 regression: control bytes survived the pre-fix
    /// validator and crashed the OAuth callback when later passed
    /// to `Response::builder().header(LOCATION, ...)`. They MUST
    /// be rejected up-front.
    #[test]
    fn rejects_control_bytes() {
        // CR / LF (the classic header-injection attempt).
        assert_eq!(sanitize_next_param("/_/admin\r\nX-Evil: 1"), None);
        // NUL byte.
        assert_eq!(sanitize_next_param("/_/admin\0"), None);
        // SOH (0x01) — the agent's specific repro example.
        assert_eq!(sanitize_next_param("/_/admin\u{0001}x"), None);
        // DEL (0x7F).
        assert_eq!(sanitize_next_param("/_/admin\u{007F}"), None);
        // Non-ASCII unicode (anything ≥ 0x80).
        assert_eq!(sanitize_next_param("/_/админ"), None);
    }

    /// S23: without DGP_TRUST_PROXY_HEADERS, a client-sent X-Forwarded-Host
    /// must not choose the OAuth redirect_uri host.
    #[test]
    fn callback_uri_ignores_forwarded_host_unless_trusted() {
        let mut h = HeaderMap::new();
        h.insert(axum::http::header::HOST, "s3.acme.example".parse().unwrap());
        h.insert("x-forwarded-host", "evil.example".parse().unwrap());
        h.insert("x-forwarded-proto", "http".parse().unwrap());
        assert_eq!(
            super::build_callback_uri_with(None, &h, false),
            "https://s3.acme.example/_/api/admin/oauth/callback"
        );
        assert_eq!(
            super::build_callback_uri_with(None, &h, true),
            "http://evil.example/_/api/admin/oauth/callback"
        );
        // SEC F-03: a public_url pins the URI, whatever the headers say.
        let mut evil = HeaderMap::new();
        evil.insert(axum::http::header::HOST, "evil.example".parse().unwrap());
        evil.insert("x-forwarded-host", "evil.example".parse().unwrap());
        for trust in [false, true] {
            for base in ["https://s3.acme.example", "https://s3.acme.example/"] {
                assert_eq!(
                    super::build_callback_uri_with(Some(base), &evil, trust),
                    "https://s3.acme.example/_/api/admin/oauth/callback"
                );
            }
        }
    }

    #[test]
    fn pinned_callback_uri_needs_a_public_url() {
        assert_eq!(super::pinned_callback_uri(None), None);
        assert_eq!(
            super::pinned_callback_uri(Some("https://s3.acme.example/")).as_deref(),
            Some("https://s3.acme.example/_/api/admin/oauth/callback")
        );
    }

    #[test]
    fn oauth_without_public_url_warns() {
        assert!(super::oauth_public_url_warning(true, None).is_some());
        assert!(super::oauth_public_url_warning(true, Some("https://s3.acme.example")).is_none());
        assert!(super::oauth_public_url_warning(false, None).is_none());
    }

    #[test]
    fn rejects_literal_space_inside() {
        // Legitimate paths use %20; a literal space here is an
        // injection attempt or malformed input.
        assert_eq!(sanitize_next_param("/_/admin path"), None);
    }

    /// Adversarial: the OAuth state-binding cookie must have the right
    /// shape — SameSite=Lax (the IdP→our-proxy redirect IS cross-site
    /// GET, so Strict would drop it), Path scoped to the OAuth
    /// endpoints, HttpOnly, short Max-Age, and `Secure` when the
    /// caller's headers indicate HTTPS via X-Forwarded-Proto.
    #[test]
    fn oauth_state_cookie_shape() {
        let h = HeaderMap::new();
        let c = oauth_state_cookie(None, "STATE_TOKEN", &h);
        assert!(c.contains("dgp_oauth_state=STATE_TOKEN"), "{c}");
        assert!(c.contains("HttpOnly"), "{c}");
        assert!(c.contains("SameSite=Lax"), "{c}");
        assert!(c.contains("Path=/_/api/admin/oauth"), "{c}");
        assert!(c.contains("Max-Age=300"), "{c}");
    }

    /// Adversarial: `extract_oauth_state_cookie` picks the state out
    /// of a multi-cookie header without confusing the prefix.
    #[test]
    fn extract_oauth_state_cookie_picks_right_value() {
        let mut h = HeaderMap::new();
        h.insert(
            axum::http::header::COOKIE,
            "foo=bar; dgp_oauth_state=xyz123; dgp_session=zzz"
                .parse()
                .unwrap(),
        );
        assert_eq!(extract_oauth_state_cookie(&h).as_deref(), Some("xyz123"));

        // Missing cookie → None.
        let mut h = HeaderMap::new();
        h.insert(
            axum::http::header::COOKIE,
            "foo=bar; baz=qux".parse().unwrap(),
        );
        assert_eq!(extract_oauth_state_cookie(&h), None);

        // No cookie header at all → None.
        assert_eq!(extract_oauth_state_cookie(&HeaderMap::new()), None);

        // Prefix-confusion regression: `dgp_oauth_state_bait=…`
        // must NOT match `dgp_oauth_state=…`.
        let mut h = HeaderMap::new();
        h.insert(
            axum::http::header::COOKIE,
            "dgp_oauth_state_bait=ATTACKER".parse().unwrap(),
        );
        assert_eq!(extract_oauth_state_cookie(&h), None);
    }

    /// `oauth_state_clear_cookie` issues a cookie with the same
    /// Path + SameSite + HttpOnly profile and Max-Age=0 so the
    /// browser actually overrides + deletes the binding cookie.
    #[test]
    fn oauth_state_clear_cookie_shape() {
        let h = HeaderMap::new();
        let c = oauth_state_clear_cookie(None, &h);
        assert!(c.contains("dgp_oauth_state="), "{c}");
        assert!(c.contains("Max-Age=0"), "{c}");
        assert!(c.contains("Path=/_/api/admin/oauth"), "{c}");
        assert!(c.contains("SameSite=Lax"), "{c}");
    }
}

#[cfg(test)]
mod provider_test_tests {
    use super::*;

    fn saved() -> crate::config_db::auth_providers::AuthProviderConfig {
        serde_json::from_value(serde_json::json!({
            "id": 1, "name": "corp", "provider_type": "oidc", "enabled": true,
            "priority": 0, "client_id": "saved-cid", "client_secret": "saved-secret",
            "issuer_url": "https://idp.example", "scopes": "openid",
            "extra_config": { "allow_local": true },
            "created_at": "", "updated_at": ""
        }))
        .unwrap()
    }

    fn form(v: serde_json::Value) -> TestProviderRequest {
        serde_json::from_value(v).unwrap()
    }

    /// H9: the form overrides the saved provider field by field, a blank
    /// secret keeps the saved one, and a missing client id or issuer is a
    /// test failure message.
    #[test]
    fn provider_test_config_truth_table() {
        let s = saved();
        let c = resolve_provider_test(Some(&s), TestProviderRequest::default()).unwrap();
        assert_eq!(
            (
                c.client_id.as_str(),
                c.client_secret.as_str(),
                c.issuer_url.as_str()
            ),
            ("saved-cid", "saved-secret", "https://idp.example")
        );
        let c = resolve_provider_test(
            Some(&s),
            form(serde_json::json!({
                "issuer_url": "https://new.example", "client_secret": "  ",
                "extra_config": {}
            })),
        )
        .unwrap();
        assert_eq!(c.issuer_url, "https://new.example");
        assert_eq!(
            c.client_secret, "saved-secret",
            "blank keeps the saved secret"
        );
        assert_eq!(
            c.extra_config,
            crate::iam::external_auth::settings::ProviderSettings::default()
        );
        let c = resolve_provider_test(Some(&s), form(serde_json::json!({"client_secret": "new"})))
            .unwrap();
        assert_eq!(c.client_secret, "new");
        // Clearing the client id in the form is not "keep".
        let e = resolve_provider_test(Some(&s), form(serde_json::json!({"client_id": ""})))
            .unwrap_err();
        assert!(e.contains("client_id"), "{e}");
        // Unsaved: the form alone.
        let e =
            resolve_provider_test(None, form(serde_json::json!({"client_id": "c"}))).unwrap_err();
        assert!(e.contains("issuer_url"), "{e}");
        let c = resolve_provider_test(
            None,
            form(serde_json::json!({"client_id": "c", "issuer_url": "https://i"})),
        )
        .unwrap();
        assert_eq!(c.client_secret, "");
        assert_eq!(c.scopes, "openid email profile");
    }

    #[test]
    fn test_body_is_optional_and_strict() {
        assert!(test_form(b"").is_ok());
        assert!(test_form(b" \n").is_ok());
        assert!(test_form(br#"{"issuer_url":"https://i"}"#).is_ok());
        assert!(test_form(b"{not json").is_err());
        assert!(test_form(br#"{"issuer":"typo"}"#).is_err());
    }
}

#[cfg(test)]
mod issuer_edit_tests {
    use super::*;
    use crate::api::admin::extract::AdminPath;
    use crate::api::admin::row_version::{RowPrecondition, VersionedJson};
    use crate::audit::{recent_audit, ring_limit};
    use crate::session::{AuthMethod, SessionKind};
    use axum::extract::FromRequestParts;

    const A: &str = "https://idp-a.example.com";
    const B: &str = "https://idp-b.example.com";

    /// State with provider okta at A, alice and bob linked under A, and one
    /// session of alice through okta and one of bob through `other`.
    async fn state(dir: &std::path::Path) -> (Arc<AdminState>, i64, [String; 2]) {
        let mut state = AdminState::for_tests(dir).await;
        let db = crate::config_db::ConfigDb::in_memory("test-pass").unwrap();
        let p = db
            .create_auth_provider(&CreateAuthProviderRequest {
                name: "okta".parse().unwrap(),
                provider_type: "oidc".into(),
                enabled: true,
                priority: 0,
                display_name: None,
                client_id: Some("cid".into()),
                client_secret: None,
                issuer_url: Some(A.into()),
                scopes: "openid".into(),
                extra_config: None,
            })
            .unwrap()
            .id;
        for (name, key, sub) in [
            ("alice", "AKALICE000000001", "sub-1"),
            ("bob", "AKBOB00000000001", "sub-2"),
        ] {
            let u = db
                .test_iam()
                .create_external_user(name, key, "secret")
                .unwrap();
            db.create_external_identity(u.id, p, sub, None, None, None, true)
                .unwrap();
        }
        let ext = crate::iam::external_auth::ExternalAuthManager::new(state.sessions.clone());
        ext.rebuild(&db.load_auth_providers().unwrap());
        let s = Arc::get_mut(&mut state).unwrap();
        s.external_auth = Some(Arc::new(ext));
        s.config_db = Some(Arc::new(tokio::sync::Mutex::new(db)));
        let session = |provider: &str, id: i64| {
            state.sessions.create_session(
                None,
                AuthMethod::External {
                    provider_name: provider.into(),
                    user: crate::iam::user_ref::UserRef::bound_for_tests(id),
                },
                SessionKind::S3BrowserLift,
            )
        };
        let tokens = [session("okta", 1), session("other", 2)];
        (state, p, tokens)
    }

    async fn put(state: &Arc<AdminState>, p: i64, ua: &str, body: serde_json::Value) -> StatusCode {
        let (mut parts, ()) = axum::http::Request::builder()
            .header(header::IF_MATCH, "*")
            .body(())
            .unwrap()
            .into_parts();
        let sent = RowPrecondition::from_request_parts(&mut parts, &())
            .await
            .unwrap();
        let mut headers = HeaderMap::new();
        headers.insert(header::USER_AGENT, ua.parse().unwrap());
        update_provider(
            State(state.clone()),
            AdminPath(p),
            headers,
            sent,
            VersionedJson(serde_json::from_value(body).unwrap()),
        )
        .await
        .status()
    }

    /// A provider delete ends the sessions that signed in through it.
    #[tokio::test]
    async fn a_provider_delete_ends_its_sessions() {
        let dir = tempfile::tempdir().unwrap();
        let (state, p, [okta, other]) = state(dir.path()).await;
        let identities = {
            let db = state.config_db.as_ref().unwrap().lock().await;
            let links = db.list_external_identities().unwrap();
            links.iter().map(|l| l.id).collect::<Vec<_>>()
        };
        let (mut parts, ()) = axum::http::Request::builder()
            .header(header::IF_MATCH, "*")
            .body(())
            .unwrap()
            .into_parts();
        let sent = RowPrecondition::from_request_parts(&mut parts, &())
            .await
            .unwrap();
        let named = serde_json::json!({ "mapping_rules": [], "identities": identities });
        let r = delete_provider(
            State(state.clone()),
            AdminPath(p),
            HeaderMap::new(),
            sent,
            Some(VersionedJson(serde_json::from_value(named).unwrap())),
        )
        .await;
        assert_eq!(
            r.map(|r| r.into_response().status()).ok(),
            Some(StatusCode::NO_CONTENT)
        );
        assert!(
            !state.sessions.validate(&okta, None),
            "the okta session ends"
        );
        assert!(
            state.sessions.validate(&other, None),
            "another provider's stays"
        );
    }

    fn audited(ua: &str) -> Vec<(String, String)> {
        let mut got: Vec<(String, String)> = recent_audit(ring_limit())
            .into_iter()
            .filter(|e| e.ua == ua && e.action != "update_auth_provider")
            .map(|e| (e.action, e.target))
            .collect();
        got.sort();
        got
    }

    #[tokio::test]
    async fn an_issuer_change_ends_the_providers_sessions() {
        let dir = tempfile::tempdir().unwrap();
        let (state, p, [okta, other]) = state(dir.path()).await;
        let ua = "issuer-edit-test-plain";
        assert_eq!(
            put(
                &state,
                p,
                ua,
                serde_json::json!({ "issuer_url": format!("{A}/") })
            )
            .await,
            StatusCode::OK
        );
        assert!(
            state.sessions.validate(&okta, None),
            "a trailing `/` is no change"
        );
        assert!(audited(ua).is_empty(), "{:?}", audited(ua));
        assert_eq!(
            put(&state, p, ua, serde_json::json!({ "issuer_url": B })).await,
            StatusCode::OK
        );
        assert!(
            !state.sessions.validate(&okta, None),
            "the okta session ends"
        );
        assert!(
            state.sessions.validate(&other, None),
            "another provider's stays"
        );
        assert_eq!(
            audited(ua),
            vec![(
                "provider_issuer_changed".into(),
                "okta: idp-a.example.com -> idp-b.example.com, 2 links inactive".into()
            )]
        );
    }

    #[tokio::test]
    async fn keep_links_is_audited_and_a_conflict_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let (state, p, _) = state(dir.path()).await;
        let ua = "issuer-edit-test-keep";
        let keep = |to: &str| serde_json::json!({ "issuer_url": to, "keep_links": true });
        assert_eq!(put(&state, p, ua, keep(B)).await, StatusCode::OK);
        assert_eq!(
            audited(ua),
            vec![
                (
                    "provider_issuer_changed".into(),
                    "okta: idp-a.example.com -> idp-b.example.com, 0 links inactive".into()
                ),
                ("provider_links_kept".into(), "okta: 2 links moved".into()),
            ]
        );
        {
            let db = state.config_db.as_ref().unwrap().lock().await;
            let carol = db
                .test_iam()
                .create_external_user("carol", "AKCAROL000000001", "s")
                .unwrap();
            let req = serde_json::from_value(serde_json::json!({ "issuer_url": A })).unwrap();
            db.update_auth_provider(
                &crate::api::admin::row_version::CheckedRow::for_tests(p),
                &req,
            )
            .unwrap();
            db.create_external_identity(carol.id, p, "sub-1", None, None, None, true)
                .unwrap();
        }
        let ua = "issuer-edit-test-refused";
        assert_eq!(put(&state, p, ua, keep(B)).await, StatusCode::CONFLICT);
        assert_eq!(
            audited(ua),
            vec![(
                "provider_links_kept_refused".into(),
                "okta: 1 conflicts".into()
            )]
        );
    }
}
