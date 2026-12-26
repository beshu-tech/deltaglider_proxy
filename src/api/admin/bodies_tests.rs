// SPDX-License-Identifier: BUSL-1.1

//! Every admin request body refuses an unknown field: one row per body type,
//! parsed as the admin API parses it (`extract::from_value`, job `params`
//! through `extract::admin_params`). A misspelled `no_overwrit` or
//! `delay_sec` is a 400 naming the field, never a dropped field.

use serde::de::DeserializeOwned;
use serde_json::{json, Value};

/// Parse `v` as a body of type `T`; `Err` holds the client message.
fn body<T: DeserializeOwned>(v: Value) -> Result<(), String> {
    super::extract::from_value::<T>(v)
        .map(|_| ())
        .map_err(|e| e.message().to_string())
}

/// Parse `v` as the job `params` of type `T`.
fn params<T: DeserializeOwned>(v: Value) -> Result<(), String> {
    super::extract::admin_params::<T>(v)
        .map(|_| ())
        .map_err(|e| e.message().to_string())
}

type Parser = fn(Value) -> Result<(), String>;

/// `(type name, parser, a valid body, JSON pointers of the nested objects)`.
fn members() -> Vec<(&'static str, Parser, Value, &'static [&'static str])> {
    use super::auth::{
        BrowserSessionConnectRequest, LoginAsRequest, LoginRequest, OpenBrowserConnectRequest,
        ResolveIamIdentityRequest,
    };
    use super::config::password::RecoverDbRequest;
    use super::config::setup::SetupAnswers;
    use super::config::{PasswordChangeRequest, TestS3Request};
    vec![
        (
            "RequeueEventOutboxRequest",
            body::<super::event_outbox::RequeueEventOutboxRequest>,
            json!({ "ids": [1] }),
            &[],
        ),
        (
            "DeliveryTestRequest",
            body::<super::event_outbox::DeliveryTestRequest>,
            json!({ "destination": "d" }),
            &[],
        ),
        (
            "WitnessPublishRequest",
            body::<super::audit::WitnessPublishRequest>,
            json!({ "storages": ["b"] }),
            &[],
        ),
        (
            "VerifyRequest",
            body::<super::delta_efficiency::VerifyRequest>,
            json!({ "bucket": "bkt", "prefix": "p/" }),
            &[],
        ),
        (
            "LoginRequest",
            body::<LoginRequest>,
            json!({ "password": "x" }),
            &[],
        ),
        (
            "ResolveIamIdentityRequest",
            body::<ResolveIamIdentityRequest>,
            json!({ "access_key_id": "AK", "secret_access_key": "s" }),
            &[],
        ),
        (
            "LoginAsRequest",
            body::<LoginAsRequest>,
            json!({ "access_key_id": "AK", "secret_access_key": "s" }),
            &[],
        ),
        (
            "BrowserSessionConnectRequest",
            body::<BrowserSessionConnectRequest>,
            json!({ "access_key_id": "AK", "secret_access_key": "s", "endpoint": "http://x" }),
            &[],
        ),
        (
            "OpenBrowserConnectRequest",
            body::<OpenBrowserConnectRequest>,
            json!({ "endpoint": "http://x" }),
            &[],
        ),
        (
            "S3SessionCredentials",
            body::<crate::session::S3SessionCredentials>,
            json!({ "endpoint": "http://x", "region": "r", "bucket": "", "access_key_id": "AK",
                    "secret_access_key": "s" }),
            &[],
        ),
        (
            "CreateBucketOnBackendRequest",
            body::<super::backends::CreateBucketOnBackendRequest>,
            json!({ "name": "b", "backend_name": "n", "encryption": { "mode": "none" } }),
            &["/encryption"],
        ),
        (
            "CreateBackendRequest",
            body::<super::backends::CreateBackendRequest>,
            json!({ "name": "n", "type": "filesystem", "path": "/x" }),
            &[],
        ),
        (
            "RevokeUserRequest",
            body::<super::sessions::RevokeUserRequest>,
            json!({ "identity": "AK" }),
            &[],
        ),
        (
            "FilterPreviewRequest",
            body::<super::filter_preview::FilterPreviewRequest>,
            json!({ "bucket": "bkt" }),
            &[],
        ),
        (
            "StartJob",
            body::<super::job_start::StartJob>,
            json!({ "kind": "delete", "params": {} }),
            &[],
        ),
        (
            "TraceRequest",
            body::<super::config::TraceRequest>,
            json!({ "method": "GET", "path": "/b/k" }),
            &[],
        ),
        (
            "PasswordChangeRequest",
            body::<PasswordChangeRequest>,
            json!({ "current_password": "a", "new_password": "b" }),
            &[],
        ),
        (
            "RecoverDbRequest",
            body::<RecoverDbRequest>,
            json!({ "candidate_password": "a" }),
            &[],
        ),
        (
            "SetupAnswers",
            body::<SetupAnswers>,
            json!({ "backend": { "type": "filesystem", "path": "/x" } }),
            &["/backend"],
        ),
        ("TestS3Request", body::<TestS3Request>, json!({}), &[]),
        // Job `params` (`POST /jobs`).
        (
            "ReencryptRequest",
            params::<super::maintenance::ReencryptRequest>,
            json!({ "buckets": ["bkt"] }),
            &[],
        ),
        (
            "BackfillRequest",
            params::<super::maintenance::BackfillRequest>,
            json!({ "buckets": ["bkt"] }),
            &[],
        ),
        (
            "MigrateBucketRequest",
            params::<super::maintenance::MigrateBucketRequest>,
            json!({ "bucket": "bkt", "target_backend": "t" }),
            &[],
        ),
        (
            "VerifyParams",
            params::<crate::replication::verify::VerifyParams>,
            json!({ "rule": "r" }),
            &[],
        ),
        (
            "StartScan",
            params::<super::bucket_scan::StartScan>,
            json!({ "bucket": "bkt" }),
            &[],
        ),
        (
            "DeleteJobRequest",
            params::<super::objects::DeleteJobRequest>,
            json!({ "bucket": "bkt", "keys": ["k"], "delay_secs": 5 }),
            &[],
        ),
        (
            "TransferRequest",
            params::<super::objects::TransferRequest>,
            json!({ "source_bucket": "src", "dest_bucket": "dst", "no_overwrite": true,
                    "items": [{ "source_key": "k", "relative": "k" }] }),
            &["/items/0"],
        ),
    ]
}

#[test]
fn every_admin_body_type_refuses_an_unknown_field() {
    let mut wrong = Vec::new();
    for (name, parse, valid, inner) in members() {
        if let Err(e) = parse(valid.clone()) {
            wrong.push(format!("{name}: the valid body is refused: {e}"));
            continue;
        }
        for at in std::iter::once(&"").chain(inner) {
            let mut bad = valid.clone();
            bad.pointer_mut(at).expect(at)["zz_unknown"] = json!(1);
            match parse(bad) {
                Ok(()) => wrong.push(format!("{name}{at}: an unknown field is dropped")),
                Err(e) if !e.contains("zz_unknown") => wrong.push(format!("{name}{at}: {e}")),
                Err(_) => {}
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// Source guard: every type a handler takes as `AdminJson<T>` or
/// `VersionedJson<T>` is a row of this table or of the IAM table.
#[test]
fn every_admin_body_type_is_in_a_table() {
    let re =
        regex_lite::Regex::new(r"(?:AdminJson|VersionedJson)\s*<\s*(?:[\w]+::)*(\w+)\s*>").unwrap();
    let known: std::collections::BTreeSet<&str> = members()
        .into_iter()
        .map(|m| m.0)
        .chain(super::iam_bodies_tests::members().into_iter().map(|m| m.0))
        .collect();
    let mut missing = std::collections::BTreeSet::new();
    for (path, text) in crate::source_scan::prod_sources("src/api/admin") {
        if path.ends_with("extract.rs") || path.ends_with("row_version.rs") {
            continue;
        }
        for c in re.captures_iter(&text) {
            let ty = &c[1];
            if ty != "Value" && !known.contains(ty) {
                missing.insert(format!("{path}: {ty}"));
            }
        }
    }
    assert!(
        missing.is_empty(),
        "add a row for each body type:\n{}",
        missing.into_iter().collect::<Vec<_>>().join("\n")
    );
}
