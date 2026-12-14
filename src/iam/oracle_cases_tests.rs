// SPDX-License-Identifier: BUSL-1.1

//! Fixed answers of the authorization middleware (#213). The answers come
//! from the middleware before the decision refactor (origin/main fe70c96e);
//! this file passes on that code and on the refactored one unchanged.

use std::net::SocketAddr;
use std::sync::Arc;

use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{Method, Request};
use axum::middleware::{from_fn, Next};
use axum::response::{IntoResponse, Response};
use axum::Router;
use tower::ServiceExt;

use super::middleware::AuthzDenied;
use super::{AuthenticatedUser, ListScope, Permission};

fn rule(effect: &str, actions: &[&str], resource: &str, cond: serde_json::Value) -> Permission {
    Permission {
        id: 0,
        effect: effect.into(),
        actions: actions.iter().map(|a| a.to_string()).collect(),
        resources: vec![resource.into()],
        conditions: (!cond.is_null()).then_some(cond),
    }
}

fn allow(actions: &[&str], resource: &str) -> Permission {
    rule("Allow", actions, resource, serde_json::Value::Null)
}

fn deny(actions: &[&str], resource: &str) -> Permission {
    rule("Deny", actions, resource, serde_json::Value::Null)
}

fn ip(op: &str, net: &str) -> serde_json::Value {
    serde_json::json!({ op: { "aws:SourceIp": net } })
}

async fn probe(req: Request<Body>) -> Response {
    let outcome = if req.extensions().get::<AuthzDenied>().is_some() {
        "denied"
    } else {
        match req.extensions().get::<ListScope>() {
            Some(ListScope::Unrestricted) => "unrestricted",
            Some(ListScope::Filtered { .. }) => "filtered",
            None => "allowed",
        }
    };
    [("x-outcome", outcome)].into_response()
}

async fn outcome(perms: Vec<Permission>, method: Method, uri: &str, peer: Option<&str>) -> String {
    let user = Arc::new(AuthenticatedUser::new("u", "AKORACLE", perms));
    let peer: Option<SocketAddr> = peer.map(|p| SocketAddr::new(p.parse().unwrap(), 4000));
    let app = Router::new()
        .fallback(probe)
        .layer(from_fn(super::authorization_middleware))
        .layer(from_fn(move |mut req: Request<Body>, next: Next| {
            let user = user.clone();
            async move {
                super::insert_request_principal(req.extensions_mut(), user);
                if let Some(p) = peer {
                    req.extensions_mut().insert(ConnectInfo(p));
                }
                next.run(req).await
            }
        }));
    let req = Request::builder()
        .method(method)
        .uri(uri)
        .body(Body::empty())
        .unwrap();
    let resp = app.oneshot(req).await.unwrap();
    match resp.headers().get("x-outcome") {
        Some(v) => v.to_str().unwrap().to_string(),
        None => format!("status {}", resp.status().as_u16()),
    }
}

/// Name, rules, method, URI, TCP peer, the answer.
type Case = (
    &'static str,
    Vec<Permission>,
    Method,
    &'static str,
    Option<&'static str>,
    &'static str,
);

const LAN: Option<&str> = Some("10.0.0.7");
const OUT: Option<&str> = Some("203.0.113.9");

#[tokio::test]
async fn the_middleware_gives_the_answers_of_origin_main() {
    let get = Method::GET;
    let put = Method::PUT;
    let del = Method::DELETE;
    let head = Method::HEAD;
    let post = Method::POST;
    let reader = || vec![allow(&["read", "list"], "b/*")];
    let prefix_reader = || vec![allow(&["read", "list"], "b/docs/*")];
    let cases: Vec<Case> = vec![
        (
            "read allows GET",
            reader(),
            get.clone(),
            "/b/k",
            LAN,
            "allowed",
        ),
        (
            "read refuses PUT",
            reader(),
            put.clone(),
            "/b/k",
            LAN,
            "denied",
        ),
        (
            "read refuses DELETE",
            reader(),
            del.clone(),
            "/b/k",
            LAN,
            "denied",
        ),
        (
            "HEAD object is a read",
            reader(),
            head.clone(),
            "/b/k",
            LAN,
            "allowed",
        ),
        (
            "another bucket",
            reader(),
            get.clone(),
            "/c/k",
            LAN,
            "denied",
        ),
        (
            "LIST on the whole bucket",
            reader(),
            get.clone(),
            "/b",
            LAN,
            "unrestricted",
        ),
        (
            "LIST with a trailing slash",
            reader(),
            get.clone(),
            "/b/",
            LAN,
            "unrestricted",
        ),
        (
            "prefix grant, LIST bucket",
            prefix_reader(),
            get.clone(),
            "/b?list-type=2",
            LAN,
            "filtered",
        ),
        (
            "prefix grant, LIST its prefix",
            prefix_reader(),
            get.clone(),
            "/b?list-type=2&prefix=docs/",
            LAN,
            "filtered",
        ),
        (
            "prefix grant, LIST another prefix",
            prefix_reader(),
            get.clone(),
            "/b?list-type=2&prefix=x/",
            LAN,
            "filtered",
        ),
        (
            "prefix grant, key inside",
            prefix_reader(),
            get.clone(),
            "/b/docs/a",
            LAN,
            "allowed",
        ),
        (
            "prefix grant, key outside",
            prefix_reader(),
            get.clone(),
            "/b/x/a",
            LAN,
            "denied",
        ),
        (
            "percent-encoded key inside",
            prefix_reader(),
            get.clone(),
            "/b/docs%2Fa",
            LAN,
            "allowed",
        ),
        (
            "explicit Deny beats Allow",
            vec![allow(&["*"], "b/*"), deny(&["read"], "b/secret/*")],
            get.clone(),
            "/b/secret/k",
            LAN,
            "denied",
        ),
        (
            "Deny elsewhere leaves the key",
            vec![allow(&["*"], "b/*"), deny(&["read"], "b/secret/*")],
            get.clone(),
            "/b/open/k",
            LAN,
            "allowed",
        ),
        (
            "Deny under a prefix filters the LIST",
            vec![allow(&["*"], "b/*"), deny(&["read", "list"], "b/secret/*")],
            get.clone(),
            "/b",
            LAN,
            "filtered",
        ),
        (
            "write allows PUT",
            vec![allow(&["write"], "b/*")],
            put.clone(),
            "/b/k",
            LAN,
            "allowed",
        ),
        (
            "delete allows DELETE",
            vec![allow(&["delete"], "b/*")],
            del.clone(),
            "/b/k",
            LAN,
            "allowed",
        ),
        (
            "batch delete with a delete grant",
            vec![allow(&["delete"], "b/u/*")],
            post.clone(),
            "/b?delete",
            LAN,
            "allowed",
        ),
        (
            "batch delete without one",
            reader(),
            post.clone(),
            "/b?delete",
            LAN,
            "denied",
        ),
        (
            "IpAddress holds inside",
            vec![rule(
                "Allow",
                &["read"],
                "b/*",
                ip("IpAddress", "10.0.0.0/8"),
            )],
            get.clone(),
            "/b/k",
            LAN,
            "allowed",
        ),
        (
            "IpAddress fails outside",
            vec![rule(
                "Allow",
                &["read"],
                "b/*",
                ip("IpAddress", "10.0.0.0/8"),
            )],
            get.clone(),
            "/b/k",
            OUT,
            "denied",
        ),
        (
            "IpAddress fails with no address",
            vec![rule(
                "Allow",
                &["read"],
                "b/*",
                ip("IpAddress", "10.0.0.0/8"),
            )],
            get.clone(),
            "/b/k",
            None,
            "denied",
        ),
        (
            "NotIpAddress Deny fires outside",
            vec![
                allow(&["read"], "b/*"),
                rule("Deny", &["read"], "b/*", ip("NotIpAddress", "10.0.0.0/8")),
            ],
            get.clone(),
            "/b/k",
            OUT,
            "denied",
        ),
        (
            "NotIpAddress Deny holds back inside",
            vec![
                allow(&["read"], "b/*"),
                rule("Deny", &["read"], "b/*", ip("NotIpAddress", "10.0.0.0/8")),
            ],
            get.clone(),
            "/b/k",
            LAN,
            "allowed",
        ),
        (
            "admin rule with an IP condition, inside",
            vec![rule("Allow", &["*"], "*", ip("IpAddress", "10.0.0.0/8"))],
            put.clone(),
            "/b/k",
            LAN,
            "allowed",
        ),
        (
            "admin rule with an IP condition, outside",
            vec![rule("Allow", &["*"], "*", ip("IpAddress", "10.0.0.0/8"))],
            put.clone(),
            "/b/k",
            OUT,
            "denied",
        ),
        (
            "s3:prefix condition, matching LIST",
            vec![rule(
                "Allow",
                &["list"],
                "b",
                serde_json::json!({"StringLike": {"s3:prefix": "docs/*"}}),
            )],
            get.clone(),
            "/b?list-type=2&prefix=docs/a",
            LAN,
            "filtered",
        ),
        (
            "s3:prefix condition, other LIST",
            vec![rule(
                "Allow",
                &["list"],
                "b",
                serde_json::json!({"StringLike": {"s3:prefix": "docs/*"}}),
            )],
            get.clone(),
            "/b?list-type=2&prefix=x/",
            LAN,
            "filtered",
        ),
        (
            "no rules at all",
            vec![],
            get.clone(),
            "/b/k",
            LAN,
            "denied",
        ),
        (
            "ListBuckets passes on",
            vec![],
            get.clone(),
            "/",
            LAN,
            "allowed",
        ),
    ];
    let mut wrong = Vec::new();
    for (name, perms, method, uri, peer, want) in cases {
        let got = outcome(perms, method.clone(), uri, peer).await;
        if got != want {
            wrong.push(format!(
                "{name}: {method} {uri} from {peer:?}: want {want}, got {got}"
            ));
        }
    }
    assert!(wrong.is_empty(), "\n{}", wrong.join("\n"));
}
