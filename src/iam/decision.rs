// SPDX-License-Identifier: BUSL-1.1

//! THE IAM decision of one S3 request. The authorization middleware and the
//! admin trace (`POST /config/trace` with a `user_id`) both call
//! [`authorize`]; no other code decides a request line (guard
//! `one_iam_decision_path` in `src/guards/auth.rs`).

use std::sync::Arc;

use iam_rs::Context;

use super::middleware::{authz_target, AuthzTarget};
use super::permissions;
use super::types::{AuthenticatedUser, ListScope, S3Action};
use crate::api::request_target::RequestTarget;

/// What the authorization layer does with the request.
#[derive(Debug, Clone)]
pub enum Verdict {
    /// No IAM check at this layer: a CORS preflight, or ListBuckets (the
    /// handler shows only the buckets the user can see).
    PassOn,
    /// Allowed; a LIST carries the scope the handler applies.
    Allowed(Option<ListScope>),
    /// Denied: recorded, and answered after the signature is verified.
    Denied,
}

/// Why the verdict is what it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Reason {
    /// A CORS preflight.
    Preflight,
    /// `GET /`: the answer lists only the buckets the user has a rule on.
    ListBucketsFiltered,
    /// An Allow matches and no Deny does.
    AllowMatched,
    /// A LIST that an Allow matches but does not cover whole: the handler
    /// filters every key.
    ListAllowNarrow,
    /// A LIST with no Allow on the prefix but a rule on the bucket: the
    /// handler filters every key.
    ListBucketVisible,
    /// A Deny matches.
    ExplicitDeny,
    /// No Allow matches.
    NoAllow,
    /// A batch delete of a user who may delete in the bucket: each key of
    /// the body is checked on its own.
    BatchDeleteAdmitted,
}

/// The decision and the inputs it was made on.
pub struct AuthzDecision<'a> {
    pub target: AuthzTarget<'a>,
    pub verdict: Verdict,
    pub reason: Reason,
    /// The policy context of the request line (`aws:SourceIp`, `s3:prefix`, ...).
    pub context: Context,
}

/// THE decision: may `user` send `method` on `target` from `client_ip`?
pub fn authorize<'a>(
    user: &Arc<AuthenticatedUser>,
    method: &axum::http::Method,
    target: &'a RequestTarget,
    client_ip: Option<std::net::IpAddr>,
) -> AuthzDecision<'a> {
    let authz = authz_target(method, target);
    let AuthzTarget {
        action,
        bucket,
        key,
        batch_delete,
    } = authz;
    // aws:SourceIp: the per-key LIST filter uses this base context as is.
    let mut base_context = Context::new();
    permissions::insert_source_ip(&mut base_context, client_ip);
    let mut context = base_context.clone();
    let decided = |verdict, reason, context| AuthzDecision {
        target: authz,
        verdict,
        reason,
        context,
    };

    if *method == axum::http::Method::OPTIONS {
        return decided(Verdict::PassOn, Reason::Preflight, context);
    }
    // Only the real service root: `//x` has an empty bucket too, but it is
    // not ListBuckets and must not skip IAM.
    if target.path == "/" && action == S3Action::List {
        return decided(Verdict::PassOn, Reason::ListBucketsFiltered, context);
    }

    if action == S3Action::List {
        context = list_context(
            &base_context,
            target.query_value("prefix").unwrap_or_default(),
            target.query_value("delimiter"),
            target
                .query_value("max-keys")
                .and_then(|v| v.parse::<f64>().ok()),
        );
    }

    if action == S3Action::List && key.is_empty() {
        let prefix = target.query_value("prefix").unwrap_or_default();
        let (verdict, reason) = list_decision(user, bucket, prefix, &base_context, &context);
        return decided(verdict, reason, context);
    }
    if batch_delete {
        return if permissions::may_attempt_batch_delete(user, bucket, &context) {
            decided(Verdict::Allowed(None), Reason::BatchDeleteAdmitted, context)
        } else {
            let reason = denial_reason(user, action, bucket, key, &context);
            decided(Verdict::Denied, reason, context)
        };
    }
    if user.can_with_context(action, bucket, key, &context) {
        decided(Verdict::Allowed(None), Reason::AllowMatched, context)
    } else {
        let reason = denial_reason(user, action, bucket, key, &context);
        decided(Verdict::Denied, reason, context)
    }
}

/// THE policy context of a LIST. AWS evaluates a LIST with no `prefix` as
/// `s3:prefix == ""`; a delimiter or a limit that the LIST does not send is absent.
pub fn list_context(
    base_context: &Context,
    prefix: &str,
    delimiter: Option<&str>,
    max_keys: Option<f64>,
) -> Context {
    use iam_rs::ContextValue;
    let mut context = base_context.clone();
    context.insert("s3:prefix".into(), ContextValue::String(prefix.into()));
    if let Some(delimiter) = delimiter {
        context.insert(
            "s3:delimiter".into(),
            ContextValue::String(delimiter.into()),
        );
    }
    if let Some(n) = max_keys {
        context.insert("s3:max-keys".into(), ContextValue::Number(n));
    }
    context
}

/// THE decision of a LIST of `bucket` under `prefix`, four ways:
///
/// 1. An Allow matches: allowed, unfiltered only when the user may see
///    every key under the prefix.
/// 2. A Deny matches (also one on a condition): denied. Deny always wins.
/// 3. Anonymous: denied. Only the public prefixes apply to it.
/// 4. Some rule on the bucket: allowed, and the handler filters every key
///    (C1: an unfiltered fallback leaked every key).
///
/// `context` holds `s3:prefix`; `base_context` does not, for the per-key filter.
pub fn list_decision(
    user: &Arc<AuthenticatedUser>,
    bucket: &str,
    prefix: &str,
    base_context: &Context,
    context: &Context,
) -> (Verdict, Reason) {
    let filtered = || {
        Some(ListScope::Filtered {
            user: user.clone(),
            context: Box::new(base_context.clone()),
        })
    };
    if user.can_with_context(S3Action::List, bucket, "", context) {
        // Defence in depth: unless coverage is proven whole, filter.
        if permissions::has_unrestricted_allow_for_bucket_prefix(user.permissions(), bucket, prefix)
        {
            (
                Verdict::Allowed(Some(ListScope::Unrestricted)),
                Reason::AllowMatched,
            )
        } else {
            (Verdict::Allowed(filtered()), Reason::ListAllowNarrow)
        }
    } else if user.is_explicitly_denied(S3Action::List, bucket, "", context) {
        (Verdict::Denied, Reason::ExplicitDeny)
    } else if user.is_anonymous() {
        (Verdict::Denied, Reason::NoAllow)
    } else if user.can_see_bucket(bucket) {
        (Verdict::Allowed(filtered()), Reason::ListBucketVisible)
    } else {
        (Verdict::Denied, Reason::NoAllow)
    }
}

/// Why a request the policy refused was refused. Explains; decides nothing.
fn denial_reason(
    user: &AuthenticatedUser,
    action: S3Action,
    bucket: &str,
    key: &str,
    context: &Context,
) -> Reason {
    if user.is_explicitly_denied(action, bucket, key, context) {
        Reason::ExplicitDeny
    } else {
        Reason::NoAllow
    }
}

/// The indexes (into `user.permissions()`) of the rules that made the
/// decision: the Deny rules that match a denial, the Allow rules that
/// admit an allowed request. Empty when no rule decided (no Allow at all,
/// a preflight, ListBuckets). Explains; decides nothing.
pub fn deciding_rules(user: &AuthenticatedUser, decision: &AuthzDecision<'_>) -> Vec<usize> {
    let AuthzTarget {
        action,
        bucket,
        key,
        ..
    } = decision.target;
    let context = &decision.context;
    let one = |p: &super::Permission| {
        AuthenticatedUser::new(&user.name, &user.access_key_id, vec![p.clone()])
    };
    let hits = |effect: &str, matches: &dyn Fn(&Arc<AuthenticatedUser>) -> bool| {
        user.permissions()
            .iter()
            .enumerate()
            .filter(|(_, p)| p.effect == effect || (effect == "Allow" && p.effect != "Deny"))
            .filter(|(_, p)| matches(&Arc::new(one(p))))
            .map(|(i, _)| i)
            .collect()
    };
    match decision.reason {
        Reason::Preflight | Reason::ListBucketsFiltered | Reason::NoAllow => Vec::new(),
        Reason::ExplicitDeny => hits("Deny", &|u| {
            u.is_explicitly_denied(action, bucket, key, context)
        }),
        Reason::AllowMatched | Reason::ListAllowNarrow => hits("Allow", &|u| {
            u.can_with_context(action, bucket, key, context)
        }),
        Reason::ListBucketVisible => hits("Allow", &|u| u.can_see_bucket(bucket)),
        Reason::BatchDeleteAdmitted => hits("Allow", &|u| {
            permissions::may_attempt_batch_delete(u, bucket, context)
        }),
    }
}
