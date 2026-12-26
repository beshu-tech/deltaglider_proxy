// SPDX-License-Identifier: BUSL-1.1

//! Admin request extractors with JSON errors.
//!
//! axum's `Json` / `Query` answer a bad input with a plain-text body such as
//! "Failed to deserialize the JSON body into the target type: dest_prefix:
//! invalid path ... at line 1 column 81". [`AdminJson`] and [`AdminQuery`]
//! run the same extraction and answer `400 {"error": <code>, "message": ...}`
//! instead: the message names the field and the rule, and the code tells
//! a path escape (`invalid_path`) and a bad bucket name (`invalid_bucket`)
//! from any other bad input (`invalid_request`). The status matches the
//! other admin validation errors (400). `admin_handlers_use_admin_extractors`
//! (below) keeps new handlers on these types.

use axum::extract::rejection::JsonRejection;
use axum::extract::{FromRequest, FromRequestParts, Request};
use axum::http::request::Parts;
use axum::http::StatusCode;
use serde::de::DeserializeOwned;

use super::AdminError;

/// JSON body extractor: `axum::Json` with a JSON error body.
pub struct AdminJson<T>(pub T);

/// Query-string extractor: `axum::extract::Query` with a JSON error body.
pub struct AdminQuery<T>(pub T);

/// The sentence for a body that is no JSON object.
const NOT_AN_OBJECT: &str = "The request body must be a JSON object.";

/// The sentence for a body sent without a JSON content type.
const SEND_JSON: &str = "Send the body as JSON, with the header Content-Type: application/json.";

/// The rejection of both extractors.
pub type AdminInputRejection = AdminError;

/// Pure: the error code for an input-rule message. The path-guard rules
/// (`path_guard::check_*`) start their messages with these phrases.
pub fn input_error_code(message: &str) -> &'static str {
    if message.contains("invalid path") {
        "invalid_path"
    } else if message.contains("invalid bucket name") {
        "invalid_bucket"
    } else {
        "invalid_request"
    }
}

/// Pure: `field: rule` when the field is known, else the rule alone.
pub fn input_error_message(field: &str, rule: &str) -> String {
    if field.is_empty() || field == "." {
        rule.to_string()
    } else {
        format!("{field}: {rule}")
    }
}

/// serde_json's Display appends " at line L column C"; drop it, the admin
/// caller wants the rule.
pub(crate) fn strip_position(e: &serde_json::Error) -> String {
    let full = e.to_string();
    let suffix = format!(" at line {} column {}", e.line(), e.column());
    full.strip_suffix(&suffix).unwrap_or(&full).to_string()
}

/// The names between backticks in `text`, in order.
fn backticked(text: &str) -> Vec<&str> {
    text.split('`').skip(1).step_by(2).collect()
}

/// Pure: the sentence for a serde data error at `path` (`.` is the body itself). serde's own words
/// never reach a client. An error that serde did not raise (a field rule such as a bucket name)
/// keeps its own sentence: `path: rule`.
pub fn data_error_sentence(path: &str, serde_text: &str) -> String {
    // A JSON array where an object belongs: serde reads its items as the fields, in order.
    let (root, rest) = match path.strip_prefix("params") {
        Some(r) if r.is_empty() || r.starts_with('.') => ("params", r.trim_start_matches('.')),
        _ => ("", path),
    };
    let at_root = rest.is_empty() || rest == ".";
    if rest.starts_with('[') || (at_root && serde_text.starts_with("invalid length")) {
        return if root.is_empty() {
            NOT_AN_OBJECT.to_string()
        } else {
            "The field \"params\" must be a JSON object.".to_string()
        };
    }
    let whole = path.is_empty() || path == ".";
    let field = |name: &str| {
        let full = if whole {
            name.to_string()
        } else {
            format!("{path}.{name}")
        };
        format!("The field \"{full}\"")
    };
    let subject = if whole {
        "The request body".to_string()
    } else {
        field_subject(path)
    };
    let names = backticked(serde_text);
    let list = |from: usize| names[from..].join(", ");
    if serde_text.starts_with("missing field") {
        return format!(
            "{} is required.",
            field(names.first().copied().unwrap_or(""))
        );
    }
    if serde_text.starts_with("unknown field") {
        let allowed = list(1);
        let name = names.first().copied().unwrap_or("");
        // The path of an unknown field already ends in its name.
        let named = if path == name || path.ends_with(&format!(".{name}")) {
            field_subject(path)
        } else {
            field(name)
        };
        return format!(
            "{} is not known here.{}",
            named,
            if allowed.is_empty() {
                String::new()
            } else {
                format!(" Use one of: {allowed}.")
            }
        );
    }
    if serde_text.starts_with("unknown variant") {
        return format!("{subject} must be one of: {}.", list(1));
    }
    let expected = serde_text.rsplit("expected ").next().unwrap_or("");
    let rule = if serde_text.starts_with("invalid type") || serde_text.starts_with("invalid value")
    {
        match expected {
            e if e.contains("string") || e.contains("char") => Some("must be text"),
            e if e.contains("boolean") => Some("must be true or false"),
            e if e.starts_with('u') || e.starts_with("usize") => {
                Some("must be a whole number of 0 or more")
            }
            e if e.starts_with('i') => Some("must be a whole number"),
            e if e.starts_with('f') => Some("must be a number"),
            e if e.contains("sequence") || e.contains("tuple") => Some("must be a list"),
            e if e.contains("map") || e.contains("struct") => Some("must be an object"),
            _ => None,
        }
    } else {
        None
    };
    match rule {
        Some(rule) => format!("{subject} {rule}."),
        None => input_error_message(path, serde_text),
    }
}

fn field_subject(path: &str) -> String {
    format!("The field \"{path}\"")
}

fn json_rejection(rej: JsonRejection) -> AdminInputRejection {
    // A data error carries the field path (axum deserializes through
    // serde_path_to_error); a syntax or content-type error does not.
    let inner = std::error::Error::source(&rej)
        .and_then(|e| e.source())
        .and_then(|e| e.downcast_ref::<serde_path_to_error::Error<serde_json::Error>>());
    let message = match (inner, &rej) {
        (Some(e), _) if e.inner().is_eof() && e.inner().line() == 1 && e.inner().column() == 0 => {
            "The request body is empty. Send a JSON object.".to_string()
        }
        (Some(e), _) if e.inner().is_syntax() || e.inner().is_eof() => {
            "The request body is not valid JSON.".to_string()
        }
        (Some(e), _) => data_error_sentence(&e.path().to_string(), &strip_position(e.inner())),
        (None, JsonRejection::MissingJsonContentType(_)) => SEND_JSON.to_string(),
        (None, JsonRejection::JsonSyntaxError(_)) => {
            "The request body is not valid JSON.".to_string()
        }
        (None, _) => rej.body_text(),
    };
    // 415 (not JSON) keeps its status; every other bad body is a 400.
    let status = if rej.status() == StatusCode::UNSUPPORTED_MEDIA_TYPE {
        rej.status()
    } else {
        StatusCode::BAD_REQUEST
    };
    AdminError::coded(input_error_code(&message), status, message)
}

/// A JSON value as [`AdminJson`] parses a body: a data error names its field.
/// A field the type does not read is refused (`strict_de`), never dropped.
pub fn from_value<T: DeserializeOwned>(value: serde_json::Value) -> Result<T, AdminError> {
    crate::strict_de::deserialize(value).map_err(|e| {
        let message = data_error_sentence(&e.path(), &strict_text(&e));
        AdminError::coded(input_error_code(&message), StatusCode::BAD_REQUEST, message)
    })
}

/// serde's words of a strict parse error, without serde_json's position.
fn strict_text(e: &crate::strict_de::StrictError<serde_json::Error>) -> String {
    e.data().map_or_else(|| e.text(), strip_position)
}

/// The `params` of a job start, parsed as [`AdminJson`] parses a body: a
/// data error names its field (`params.<path>`), with the same error code.
pub fn admin_params<T: DeserializeOwned>(params: serde_json::Value) -> Result<T, AdminError> {
    crate::strict_de::deserialize(params).map_err(|e| {
        let path = e.path();
        let field = if path == "." {
            "params".to_string()
        } else {
            format!("params.{path}")
        };
        let message = data_error_sentence(&field, &strict_text(&e));
        AdminError::coded(input_error_code(&message), StatusCode::BAD_REQUEST, message)
    })
}

/// A query string as [`AdminQuery`] parses it: a key the type does not read
/// is refused (`strict_de`), never dropped.
pub fn from_query<T: DeserializeOwned>(query: &str) -> Result<T, AdminError> {
    let de = serde_urlencoded::Deserializer::new(form_urlencoded::parse(query.as_bytes()));
    crate::strict_de::deserialize(de).map_err(|e| {
        let message = e.to_string();
        AdminError::coded(
            input_error_code(&message),
            StatusCode::BAD_REQUEST,
            query_error_sentence(&message),
        )
    })
}

/// Pure: the sentence for a query-string error (`field: rule` from serde).
/// A field rule of a validated type keeps its own sentence; no parser words.
fn query_error_sentence(message: &str) -> String {
    if message.starts_with("missing field") {
        return format!(
            "The query parameter \"{}\" is required.",
            backticked(message).first().copied().unwrap_or("")
        );
    }
    let (field, rule) = message.split_once(": ").unwrap_or(("", message));
    let subject = if field.is_empty() {
        "The query string".to_string()
    } else {
        format!("The query parameter \"{field}\"")
    };
    let plain = match rule {
        r if r.contains("invalid digit")
            || r.contains("parse integer")
            || r.contains("number too")
            || r.contains("too large")
            || r.contains("too small") =>
        {
            "must be a whole number of 0 or more"
        }
        r if r.contains("float") => "must be a number",
        r if r.contains("`true` or `false`") => "must be true or false",
        r if r.starts_with("unknown field") => {
            let name = backticked(r).first().copied().unwrap_or(field);
            return format!("The query parameter \"{name}\" is not known here.");
        }
        r if r.starts_with("unknown variant") => {
            return format!(
                "{subject} must be one of: {}.",
                backticked(r)[1..].join(", ")
            );
        }
        r if input_error_code(r) != "invalid_request" => return input_error_message(field, r),
        _ => "is not valid",
    };
    format!("{subject} {plain}.")
}

impl<T, S> FromRequest<S> for AdminJson<T>
where
    T: DeserializeOwned,
    S: Send + Sync,
{
    type Rejection = AdminInputRejection;

    async fn from_request(req: Request, state: &S) -> Result<Self, Self::Rejection> {
        // Every admin body is a JSON object: serde would read an array as the fields in order.
        let axum::Json(value) = axum::Json::<serde_json::Value>::from_request(req, state)
            .await
            .map_err(json_rejection)?;
        if !value.is_object() {
            return Err(AdminError::invalid(NOT_AN_OBJECT));
        }
        from_value::<T>(value).map(AdminJson)
    }
}

/// THE decision of every optional admin body (`Option<X<T>>`): a request
/// with a `Content-Type` is handed back to be parsed; an empty body without
/// one is "no body"; a non-empty body without one is 415, never ignored.
pub(crate) async fn optional_request<S: Send + Sync>(
    req: Request,
    state: &S,
) -> Result<Option<Request>, AdminError> {
    if req.headers().contains_key(axum::http::header::CONTENT_TYPE) {
        return Ok(Some(req));
    }
    let body = axum::body::Bytes::from_request(req, state)
        .await
        .map_err(|r| AdminError::coded("invalid_request", r.status(), r.body_text()))?;
    if body.is_empty() {
        return Ok(None);
    }
    Err(AdminError::coded(
        "invalid_request",
        StatusCode::UNSUPPORTED_MEDIA_TYPE,
        SEND_JSON,
    ))
}

/// `Option<X<T>>` for the admin body extractor `X`, through
/// [`optional_request`]. The only `OptionalFromRequest` impl of the admin API
/// (source guard `optional_bodies_use_the_one_decision`).
macro_rules! optional_admin_body {
    ($ty:ident) => {
        impl<T, S> axum::extract::OptionalFromRequest<S> for $ty<T>
        where
            T: serde::de::DeserializeOwned,
            S: Send + Sync,
        {
            type Rejection = $crate::api::admin::AdminError;

            async fn from_request(
                req: axum::extract::Request,
                state: &S,
            ) -> Result<Option<Self>, Self::Rejection> {
                match $crate::api::admin::extract::optional_request(req, state).await? {
                    None => Ok(None),
                    Some(req) => <Self as axum::extract::FromRequest<S>>::from_request(req, state)
                        .await
                        .map(Some),
                }
            }
        }
    };
}
pub(crate) use optional_admin_body;

optional_admin_body!(AdminJson);

impl<T, S> FromRequestParts<S> for AdminQuery<T>
where
    T: DeserializeOwned,
    S: Send + Sync,
{
    type Rejection = AdminInputRejection;

    async fn from_request_parts(parts: &mut Parts, _state: &S) -> Result<Self, Self::Rejection> {
        from_query(parts.uri.query().unwrap_or_default()).map(AdminQuery)
    }
}

/// Query extractor for a redirect that another party writes (an IdP's OAuth
/// callback adds keys such as `scope` or `iss`): a key the type does not read
/// is skipped. Every other admin query is an [`AdminQuery`].
pub struct RedirectQuery<T>(pub T);

mod redirect {
    pub trait Sealed {}
}

/// The query types of [`RedirectQuery`]: sealed, so only the OAuth callback skips keys.
pub trait RedirectParams: redirect::Sealed + DeserializeOwned {}

impl redirect::Sealed for super::external_auth::OAuthCallbackQuery {}
impl RedirectParams for super::external_auth::OAuthCallbackQuery {}

impl<T, S> FromRequestParts<S> for RedirectQuery<T>
where
    T: RedirectParams,
    S: Send + Sync,
{
    type Rejection = AdminInputRejection;

    async fn from_request_parts(parts: &mut Parts, _state: &S) -> Result<Self, Self::Rejection> {
        let query = parts.uri.query().unwrap_or_default();
        let de = serde_urlencoded::Deserializer::new(form_urlencoded::parse(query.as_bytes()));
        serde_path_to_error::deserialize(de)
            .map(RedirectQuery)
            .map_err(|e| {
                let message = e.to_string();
                AdminError::coded(
                    input_error_code(&message),
                    StatusCode::BAD_REQUEST,
                    query_error_sentence(&message),
                )
            })
    }
}

/// Path-parameter extractor: `axum::extract::Path` with a JSON error body and a plain sentence.
pub struct AdminPath<T>(pub T);

impl<T, S> FromRequestParts<S> for AdminPath<T>
where
    T: DeserializeOwned + Send,
    S: Send + Sync,
{
    type Rejection = AdminInputRejection;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Self::Rejection> {
        axum::extract::Path::<T>::from_request_parts(parts, state)
            .await
            .map(|axum::extract::Path(v)| AdminPath(v))
            .map_err(path_rejection)
    }
}

/// Pure: the sentence for a path parameter that does not parse. The rule of a validated type
/// (`AdminBucket`) arrives as its own sentence; a number that is no number says so.
fn path_rejection(rej: axum::extract::rejection::PathRejection) -> AdminInputRejection {
    use axum::extract::rejection::PathRejection as P;
    let message = match &rej {
        P::FailedToDeserializePathParams(e) => {
            let text = e.body_text();
            let text = text.strip_prefix("Invalid URL: ").unwrap_or(&text);
            if text.contains("to a `i64`") || text.contains("to a `u64`") {
                "The id in the path must be a whole number.".to_string()
            } else {
                text.to_string()
            }
        }
        _ => rej.body_text(),
    };
    AdminError::coded(input_error_code(&message), StatusCode::BAD_REQUEST, message)
}

/// The peer address when the listener gives one (unit-test routers do not).
pub struct PeerInfo(pub Option<axum::extract::ConnectInfo<std::net::SocketAddr>>);

impl<S: Send + Sync> FromRequestParts<S> for PeerInfo {
    type Rejection = std::convert::Infallible;

    async fn from_request_parts(parts: &mut Parts, _: &S) -> Result<Self, Self::Rejection> {
        Ok(PeerInfo(parts.extensions.get().copied()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::admin::path_guard::{AdminBucket, AdminObjectPath};
    use axum::body::Body;
    use axum::routing::{get, post};
    use axum::Router;
    use tower::ServiceExt;

    #[derive(serde::Deserialize)]
    #[allow(dead_code)]
    struct Body1 {
        bucket: AdminBucket,
        dest_prefix: AdminObjectPath,
        count: u32,
    }

    impl super::redirect::Sealed for Body1 {}
    impl super::RedirectParams for Body1 {}

    async fn call(req: axum::http::Request<Body>) -> (StatusCode, serde_json::Value) {
        let app = Router::new()
            .route("/j", post(|AdminJson(_b): AdminJson<Body1>| async { "ok" }))
            .route(
                "/q",
                get(|AdminQuery(_b): AdminQuery<Body1>| async { "ok" }),
            );
        let resp = app.oneshot(req).await.unwrap();
        let status = resp.status();
        let bytes = axum::body::to_bytes(resp.into_body(), 1 << 16)
            .await
            .unwrap();
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null),
        )
    }

    fn json_req(body: &str) -> axum::http::Request<Body> {
        axum::http::Request::post("/j")
            .header("content-type", "application/json")
            .body(Body::from(body.to_string()))
            .unwrap()
    }

    #[tokio::test]
    async fn path_escape_in_a_json_body_is_a_clean_json_400() {
        let (status, body) = call(json_req(
            r#"{"bucket":"releases","dest_prefix":"../x/","count":1}"#,
        ))
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(body["error"], "invalid_path", "{body}");
        assert_eq!(
            body["message"],
            "dest_prefix: invalid path \"../x/\": '.' and '..' segments are not allowed.",
            "{body}"
        );
    }

    #[tokio::test]
    async fn bad_bucket_and_other_data_errors_get_their_codes() {
        let (s, b) = call(json_req(r#"{"bucket":"/etc","dest_prefix":"","count":1}"#)).await;
        assert_eq!(
            (s, b["error"].as_str()),
            (StatusCode::BAD_REQUEST, Some("invalid_bucket"))
        );
        assert!(
            b["message"]
                .as_str()
                .unwrap()
                .starts_with("Bucket: invalid bucket name"),
            "{b}"
        );
        let (s, b) = call(json_req(
            r#"{"bucket":"releases","dest_prefix":"","count":"x"}"#,
        ))
        .await;
        assert_eq!(
            (s, b["error"].as_str()),
            (StatusCode::BAD_REQUEST, Some("invalid_request"))
        );
        assert!(
            b["message"]
                .as_str()
                .unwrap()
                .starts_with("The field \"count\" must be a whole number"),
            "{b}"
        );
        let (s, b) = call(json_req("{not json")).await;
        assert_eq!(
            (s, b["error"].as_str()),
            (StatusCode::BAD_REQUEST, Some("invalid_request"))
        );
    }

    /// No serde or parser words reach a client: a body that is not JSON, an
    /// empty body and a bad query value each get one plain sentence.
    #[tokio::test]
    async fn syntax_empty_and_query_errors_are_plain_sentences() {
        for (body, want) in [
            ("{1:2}", "The request body is not valid JSON."),
            ("{\"bucket\":", "The request body is not valid JSON."),
            ("", "The request body is empty. Send a JSON object."),
        ] {
            let (s, b) = call(json_req(body)).await;
            assert_eq!(s, StatusCode::BAD_REQUEST, "{body:?}");
            assert_eq!(b["message"], want, "{body:?}: {b}");
        }
        for (query, want) in [
            (
                "bucket=releases&dest_prefix=x&count=abc",
                "The query parameter \"count\" must be a whole number of 0 or more.",
            ),
            (
                "bucket=releases&dest_prefix=x&count=-1",
                "The query parameter \"count\" must be a whole number of 0 or more.",
            ),
            (
                "bucket=releases&dest_prefix=x",
                "The query parameter \"count\" is required.",
            ),
        ] {
            let req = axum::http::Request::get(format!("/q?{query}"))
                .body(Body::empty())
                .unwrap();
            let (s, b) = call(req).await;
            assert_eq!(s, StatusCode::BAD_REQUEST, "{query}");
            assert_eq!(b["message"], want, "{query}: {b}");
        }
    }

    /// A JSON array body is no object: one plain sentence, whatever the items are.
    #[tokio::test]
    async fn an_array_body_says_that_an_object_is_needed() {
        for body in [
            r#"["x"]"#,
            "[]",
            r#"["releases","",1]"#,
            "[1,2,3,4]",
            "null",
            "1",
            r#""x""#,
        ] {
            let (s, b) = call(json_req(body)).await;
            assert_eq!(s, StatusCode::BAD_REQUEST, "{body}");
            assert_eq!(
                b["message"], "The request body must be a JSON object.",
                "{body}: {b}"
            );
        }
    }

    /// Pins the wire bytes of a rejection: content type and key order.
    #[tokio::test]
    async fn rejection_body_bytes_are_pinned() {
        let app = Router::new().route("/j", post(|AdminJson(_b): AdminJson<Body1>| async { "ok" }));
        let r = app.oneshot(json_req("{not json")).await.unwrap();
        assert_eq!(r.status(), StatusCode::BAD_REQUEST);
        assert_eq!(r.headers()["content-type"], "application/json");
        let b = axum::body::to_bytes(r.into_body(), 1 << 16).await.unwrap();
        let text = std::str::from_utf8(&b).unwrap();
        assert!(
            text.starts_with("{\"error\":\"invalid_request\",\"message\":\""),
            "{text}"
        );
    }

    #[tokio::test]
    async fn non_json_content_type_keeps_415_with_a_json_body() {
        let req = axum::http::Request::post("/j")
            .body(Body::from("{}"))
            .unwrap();
        let (s, b) = call(req).await;
        assert_eq!(s, StatusCode::UNSUPPORTED_MEDIA_TYPE);
        assert_eq!(b["error"], "invalid_request");
    }

    #[tokio::test]
    async fn path_escape_in_a_query_is_a_clean_json_400() {
        let req = axum::http::Request::get("/q?bucket=releases&dest_prefix=..%2Fx&count=1")
            .body(Body::empty())
            .unwrap();
        let (s, b) = call(req).await;
        assert_eq!(s, StatusCode::BAD_REQUEST);
        assert_eq!(b["error"], "invalid_path", "{b}");
        assert!(
            b["message"]
                .as_str()
                .unwrap()
                .contains("'..' segments are not allowed"),
            "{b}"
        );
    }

    /// serde's words never reach a client: each data error is one sentence with the field and the rule.
    #[test]
    fn a_data_error_is_a_plain_sentence() {
        for (path, serde, want) in [
            (
                "name",
                "invalid type: integer `123`, expected a string",
                "The field \"name\" must be text.",
            ),
            (
                "on",
                "invalid type: string \"x\", expected a boolean",
                "The field \"on\" must be true or false.",
            ),
            (
                "n",
                "invalid type: string \"x\", expected u32",
                "The field \"n\" must be a whole number of 0 or more.",
            ),
            (
                "n",
                "invalid value: integer `-1`, expected u64",
                "The field \"n\" must be a whole number of 0 or more.",
            ),
            (
                "p",
                "invalid type: string \"all\", expected a sequence",
                "The field \"p\" must be a list.",
            ),
            (
                "p[0]",
                "invalid type: string \"all\", expected struct Permission",
                "The field \"p[0]\" must be an object.",
            ),
            (
                "[0]",
                "invalid type: string \"x\", expected a string",
                "The request body must be a JSON object.",
            ),
            (
                ".",
                "invalid length 0, expected struct Body1 with 3 elements",
                "The request body must be a JSON object.",
            ),
            (
                "params.[0]",
                "invalid type: integer `1`, expected a string",
                "The field \"params\" must be a JSON object.",
            ),
            (
                "params",
                "invalid length 1, expected struct P with 2 elements",
                "The field \"params\" must be a JSON object.",
            ),
            (
                ".",
                "missing field `name`",
                "The field \"name\" is required.",
            ),
            (
                "p[0]",
                "missing field `actions`",
                "The field \"p[0].actions\" is required.",
            ),
            (
                "mode",
                "unknown variant `x`, expected `a` or `b`",
                "The field \"mode\" must be one of: a, b.",
            ),
            (
                ".",
                "unknown field `x`, expected `a` or `b`",
                "The field \"x\" is not known here. Use one of: a, b.",
            ),
            (
                "bucket",
                "invalid bucket name: too short",
                "bucket: invalid bucket name: too short",
            ),
        ] {
            assert_eq!(data_error_sentence(path, serde), want, "{path}: {serde}");
        }
    }

    /// R28-2: an unknown field is named once, at its real path (serde_path_to_error's path of an
    /// unknown field already ends in its name), at the top, nested, and in job `params`.
    #[test]
    fn an_unknown_field_is_named_once() {
        #[derive(serde::Deserialize, Debug)]
        #[serde(deny_unknown_fields)]
        #[allow(dead_code)]
        struct Inner {
            a: Option<u32>,
        }
        #[derive(serde::Deserialize, Debug)]
        #[serde(deny_unknown_fields)]
        #[allow(dead_code)]
        struct Outer {
            p: Option<Vec<Inner>>,
        }
        let msg = |e: AdminError| e.message().to_string();
        for (body, want) in [
            (
                serde_json::json!({"foo": 1}),
                "The field \"foo\" is not known here. Use one of: p.",
            ),
            (
                serde_json::json!({"p": [{"bar": 1}]}),
                "The field \"p[0].bar\" is not known here. Use one of: a.",
            ),
        ] {
            let e = from_value::<Outer>(body.clone()).unwrap_err();
            assert_eq!(msg(e), want, "{body}");
        }
        let e = admin_params::<Outer>(serde_json::json!({"foo": 1})).unwrap_err();
        assert_eq!(
            msg(e),
            "The field \"params.foo\" is not known here. Use one of: p."
        );
        assert_eq!(
            data_error_sentence("p[0]", "missing field `a`"),
            "The field \"p[0].a\" is required.",
            "a missing field's path is its parent"
        );
    }

    #[test]
    fn codes_and_messages() {
        assert_eq!(input_error_code("invalid path \"..\": x"), "invalid_path");
        assert_eq!(
            input_error_code("invalid path: contains NUL"),
            "invalid_path"
        );
        assert_eq!(input_error_code("invalid bucket name: x"), "invalid_bucket");
        assert_eq!(
            input_error_code("missing field `bucket`"),
            "invalid_request"
        );
        assert_eq!(input_error_message("a.b", "rule"), "a.b: rule");
        assert_eq!(input_error_message("", "rule"), "rule");
        assert_eq!(input_error_message(".", "rule"), "rule");
    }

    #[tokio::test]
    async fn an_unknown_query_parameter_is_refused_with_its_name() {
        let req = axum::http::Request::get("/q?bucket=releases&dest_prefix=x/&count=1&cuont=2")
            .body(Body::empty())
            .unwrap();
        let (s, b) = call(req).await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{b}");
        assert_eq!(b["error"], "invalid_request", "{b}");
        assert_eq!(
            b["message"], "The query parameter \"cuont\" is not known here.",
            "{b}"
        );
    }

    #[tokio::test]
    async fn a_redirect_query_skips_the_keys_another_party_adds() {
        let app = Router::new().route(
            "/r",
            get(|RedirectQuery(b): RedirectQuery<Body1>| async move { b.count.to_string() }),
        );
        let req =
            axum::http::Request::get("/r?bucket=releases&dest_prefix=x/&count=7&scope=openid")
                .body(Body::empty())
                .unwrap();
        let resp = app.oneshot(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
    }

    #[tokio::test]
    async fn an_optional_body_without_a_content_type_is_refused_unless_empty() {
        use crate::api::admin::row_version::VersionedJson;
        let some = |b: bool| if b { "some" } else { "none" };
        let app = Router::new()
            .route(
                "/json",
                post(move |b: Option<AdminJson<Body1>>| async move { some(b.is_some()) }),
            )
            .route(
                "/versioned",
                post(move |b: Option<VersionedJson<Body1>>| async move { some(b.is_some()) }),
            );
        for route in ["/json", "/versioned"] {
            let send = |body: &'static str| {
                let app = app.clone();
                async move {
                    let req = axum::http::Request::post(route)
                        .body(Body::from(body))
                        .unwrap();
                    let resp = app.oneshot(req).await.unwrap();
                    let status = resp.status();
                    let bytes = axum::body::to_bytes(resp.into_body(), 1 << 16)
                        .await
                        .unwrap();
                    (status, String::from_utf8_lossy(&bytes).to_string())
                }
            };
            assert_eq!(
                send("").await,
                (StatusCode::OK, "none".to_string()),
                "{route}"
            );
            let (s, b) = send(r#"{"bucket":"releases","dest_prefix":"","count":1}"#).await;
            assert_eq!(s, StatusCode::UNSUPPORTED_MEDIA_TYPE, "{route}: {b}");
            assert!(b.contains("Content-Type: application/json"), "{route}: {b}");
        }
    }

    /// Source guard: every `OptionalFromRequest` impl of the admin API comes
    /// from `optional_admin_body!`, so it decides through `optional_request`.
    #[test]
    fn optional_bodies_use_the_one_decision() {
        let needle = ["OptionalFromRequest", "<"].concat();
        let mut bad = Vec::new();
        for p in crate::source_scan::rust_files("src") {
            let src = std::fs::read_to_string(&p).unwrap();
            let own = p.ends_with("api/admin/extract.rs");
            let n = src.matches(needle.as_str()).count();
            if n > usize::from(own) {
                bad.push(p.display().to_string());
            }
        }
        assert!(bad.is_empty(), "use optional_admin_body!: {bad:?}");
    }

    /// Source guard: admin handlers take bodies, queries and path parameters
    /// through `AdminJson` / `AdminQuery` / `AdminPath` (also as `Option<…>`),
    /// never the axum types whose rejection is plain text.
    #[test]
    fn admin_handlers_use_admin_extractors() {
        let re = regex_lite::Regex::new(
            r"(\w+\)|\bbody)\s*:\s*(Option<)?(axum::extract::|axum::)?(Json|Query|Form)<",
        )
        .unwrap();
        let path_re = regex_lite::Regex::new(r"(^|[^A-Za-z])Path<").unwrap();
        let mut bad = Vec::new();
        for p in crate::source_scan::rust_files("src/api/admin") {
            let src = std::fs::read_to_string(&p).unwrap();
            let own = p.ends_with("extract.rs") || p.ends_with("path_guard.rs");
            for (i, line) in src.lines().enumerate() {
                let code = line.trim_start();
                let raw_path = !own && !code.starts_with("//") && path_re.is_match(line);
                if re.is_match(line) || raw_path {
                    bad.push(format!("{}:{}: {}", p.display(), i + 1, line.trim()));
                }
            }
        }
        assert!(
            bad.is_empty(),
            "use AdminJson / AdminQuery:\n{}",
            bad.join("\n")
        );
    }
}
