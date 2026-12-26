// SPDX-License-Identifier: BUSL-1.1

//! Every admin request body and query string refuses an unknown field: one
//! row per type, parsed as the admin API parses it (`extract::from_value`,
//! job `params` through `extract::admin_params`, queries through
//! `extract::from_query`). A misspelled `no_overwrit` or `iam_mode` is a 400
//! naming the field, never a dropped field.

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
        regex_lite::Regex::new(r"(?:AdminJson|VersionedJson)\s*<\s*(?:[\w]+::)*(\w+)\s*,?\s*>")
            .unwrap();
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

/// Parse `q` as the query string of type `T`.
fn query<T: DeserializeOwned>(q: &str) -> Result<(), String> {
    super::extract::from_query::<T>(q)
        .map(|_| ())
        .map_err(|e| e.message().to_string())
}

type QueryParser = fn(&str) -> Result<(), String>;

/// `(type name, parser, a valid query string)`.
fn queries() -> Vec<(&'static str, QueryParser, &'static str)> {
    use super::config::{document_level, section_level, trace};
    vec![
        (
            "ActionQuery",
            query::<super::jobs::ActionQuery>,
            "run_id=1&instance=a&fresh=true",
        ),
        ("AuditQuery", query::<super::audit::AuditQuery>, "limit=5"),
        (
            "EfficiencyQuery",
            query::<super::delta_efficiency::EfficiencyQuery>,
            "bucket=bkt&min_deltas=3",
        ),
        (
            "EncryptionPreviewQuery",
            query::<super::backends::EncryptionPreviewQuery>,
            "backend=b",
        ),
        (
            "EventOutboxQuery",
            query::<super::event_outbox::EventOutboxQuery>,
            "limit=1&offset=0&status=failed&sort=occurred_at&order=desc",
        ),
        (
            "ExportIamQuery",
            query::<document_level::ExportIamQuery>,
            "include_secrets=true",
        ),
        (
            "ExportQuery",
            query::<super::backup::ExportQuery>,
            "format=json",
        ),
        (
            "FailuresQuery",
            query::<super::jobs::FailuresQuery>,
            "limit=1&run_id=2",
        ),
        (
            "ImportQuery",
            query::<super::backup::ImportQuery>,
            "mode=full&iam=merge",
        ),
        (
            "LegacyKeyUsageQuery",
            query::<super::backends::LegacyKeyUsageQuery>,
            "limit=1&fresh=true&bucket=bkt",
        ),
        (
            "ListAllQuery",
            query::<super::objects::ListAllQuery>,
            "bucket=bkt&prefix=p/&start_after=a",
        ),
        (
            "LogsQueryParams",
            query::<super::logs::LogsQueryParams>,
            "limit=1&level=info&target=t&q=x&after=3",
        ),
        (
            "OAuthAuthorizeQuery",
            query::<super::external_auth::OAuthAuthorizeQuery>,
            "next=/_/",
        ),
        (
            "PrefixQuery",
            query::<super::scanner::PrefixQuery>,
            "prefix=p/",
        ),
        (
            "RuleRunsQuery",
            query::<super::jobs::RuleRunsQuery>,
            "limit=1&before=2",
        ),
        (
            "RunsQuery",
            query::<super::job_runs::RunsQuery>,
            "status=failed&kind=k&rule=r&bucket=bkt&noop=true&cursor=c&limit=1",
        ),
        (
            "SearchQuery",
            query::<super::object_search::SearchQuery>,
            "bucket=bkt&prefix=p/&q=x&cursor=c",
        ),
        (
            "SectionFilterQuery",
            query::<document_level::SectionFilterQuery>,
            "section=admission",
        ),
        (
            "SectionGetQuery",
            query::<section_level::SectionGetQuery>,
            "format=yaml",
        ),
        (
            "TraceQuery",
            query::<trace::TraceQuery>,
            "method=GET&path=/bkt/k",
        ),
        (
            "ZipQuery",
            query::<super::objects::ZipQuery>,
            "bucket=bkt&prefix=p/&keys=%5B%22a%22%5D",
        ),
    ]
}

#[test]
fn every_admin_query_type_refuses_an_unknown_parameter() {
    let mut wrong = Vec::new();
    for (name, parse, valid) in queries() {
        if let Err(e) = parse(valid) {
            wrong.push(format!("{name}: the valid query is refused: {e}"));
            continue;
        }
        match parse(&format!("{valid}&zz_unknown=1")) {
            Ok(()) => wrong.push(format!("{name}: an unknown parameter is dropped")),
            Err(e) if !e.contains("zz_unknown") => wrong.push(format!("{name}: {e}")),
            Err(_) => {}
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// Source guard: every type a handler takes as `AdminQuery<T>` is a row of
/// the query table; `RedirectQuery` (keys skipped) is the IdP callback only.
#[test]
fn every_admin_query_type_is_in_the_table() {
    let re = regex_lite::Regex::new(r"(AdminQuery|RedirectQuery)\s*<\s*(?:[\w]+::)*(\w+)\s*,?\s*>")
        .unwrap();
    let known: std::collections::BTreeSet<&str> = queries().into_iter().map(|q| q.0).collect();
    let mut wrong = std::collections::BTreeSet::new();
    for (path, text) in crate::source_scan::prod_sources("src/api/admin") {
        if path.ends_with("extract.rs") {
            continue;
        }
        for c in re.captures_iter(&text) {
            let ok = match &c[1] {
                "RedirectQuery" => &c[2] == "OAuthCallbackQuery",
                _ => known.contains(&c[2]),
            };
            if !ok {
                wrong.insert(format!("{path}: {}<{}>", &c[1], &c[2]));
            }
        }
    }
    assert!(
        wrong.is_empty(),
        "add a query table row for each type:\n{}",
        wrong.into_iter().collect::<Vec<_>>().join("\n")
    );
}
