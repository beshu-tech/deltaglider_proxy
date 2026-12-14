// SPDX-License-Identifier: BUSL-1.1

//! The IAM trace (#213) equals the live request path: the admission
//! middleware, the SigV4 principal lookup and the authorization middleware
//! in one axum stack, against `trace_iam`, over (user, action, bucket, key, IP).

use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;

use axum::body::Body;
use axum::extract::{ConnectInfo, State};
use axum::http::{Method, Request, StatusCode};
use axum::middleware::{from_fn, from_fn_with_state, Next};
use axum::response::{IntoResponse, Response};
use axum::Router;
use proptest::prelude::*;
use tower::ServiceExt;

use super::trace::trace_iam;
use crate::admission::{AdmissionBlockSpec, SharedAdmissionChain};
use crate::iam::middleware::AuthzDenied;
use crate::iam::{Group, IamIndex, IamUser, ListScope, Permission, PrincipalLookup};

const ADMISSION: &str = r#"
- name: deny-lan-b2
  match:
    source_ip_list: ["192.168.0.0/16"]
    bucket: b2
  action: deny
"#;

fn chain() -> SharedAdmissionChain {
    let specs: Vec<AdmissionBlockSpec> = serde_yaml::from_str(ADMISSION).unwrap();
    crate::admission::build_shared_chain_from_parts(&Default::default(), &specs)
}

fn rule(effect: &str, actions: &[&str], resource: &str, cond: Option<&str>) -> Permission {
    Permission {
        id: 0,
        effect: effect.into(),
        actions: actions.iter().map(|a| a.to_string()).collect(),
        resources: vec![resource.into()],
        // "Op net" is an aws:SourceIp condition; "Op key value" names its key.
        conditions: cond.map(|c| match c.split(' ').collect::<Vec<_>>()[..] {
            [op, net] => serde_json::json!({ op: { "aws:SourceIp": net } }),
            [op, key, value] => serde_json::json!({ op: { key: value } }),
            _ => panic!("bad condition {c}"),
        }),
    }
}

fn user(id: i64, enabled: bool, permissions: Vec<Permission>, group_ids: Vec<i64>) -> IamUser {
    IamUser {
        id,
        name: format!("u{id}"),
        access_key_id: format!("AKTRACE{id}"),
        secret_access_key: String::new(),
        enabled,
        created_at: String::new(),
        permissions,
        group_ids,
        auth_source: "local".into(),
        iam_policies: Vec::new(),
    }
}

fn group(permissions: Vec<Permission>) -> Group {
    Group {
        id: 7,
        name: "ops".into(),
        description: String::new(),
        permissions,
        member_ids: Vec::new(),
        created_at: String::new(),
    }
}

/// The SigV4 layer's principal step: the same `IamIndex::resolve`.
async fn sigv4(State(index): State<Arc<IamIndex>>, mut req: Request<Body>, next: Next) -> Response {
    let ak = req.headers()["x-test-ak"].to_str().unwrap().to_string();
    match index.resolve(&ak) {
        PrincipalLookup::Enabled(p) => {
            crate::iam::insert_request_principal(req.extensions_mut(), p.clone());
            next.run(req).await
        }
        _ => (StatusCode::FORBIDDEN, [("x-outcome", "user_disabled")]).into_response(),
    }
}

/// The TCP peer, when the request has one.
async fn peer(mut req: Request<Body>, next: Next) -> Response {
    if let Some(ip) = req.headers().get("x-test-peer") {
        let ip: IpAddr = ip.to_str().unwrap().parse().unwrap();
        req.extensions_mut()
            .insert(ConnectInfo(SocketAddr::new(ip, 4000)));
    }
    next.run(req).await
}

/// The trusted reverse proxy of these tests (`DGP_TRUSTED_PROXY_CIDRS`).
const PROXY: &str = "198.18.0.1";

/// How the client address reaches the proxy.
#[derive(Debug, Clone, Copy)]
enum From {
    /// The TCP peer.
    Direct(&'static str),
    /// `X-Forwarded-For` from the trusted proxy.
    Proxied(&'static str),
    /// `X-Forwarded-For` from a peer that is not a trusted proxy.
    Spoofed(&'static str),
    /// No peer (no `ConnectInfo`), with or without `X-Forwarded-For`.
    Missing(Option<&'static str>),
}

impl From {
    fn peer(self) -> Option<IpAddr> {
        match self {
            From::Direct(ip) => Some(ip.parse().unwrap()),
            From::Proxied(_) => Some(PROXY.parse().unwrap()),
            From::Spoofed(_) => Some(OUTSIDE.parse().unwrap()),
            From::Missing(_) => None,
        }
    }

    fn forwarded_for(self) -> Option<&'static str> {
        match self {
            From::Direct(_) => None,
            From::Proxied(ip) | From::Spoofed(ip) => Some(ip),
            From::Missing(xff) => xff,
        }
    }

    fn headers(self) -> axum::http::HeaderMap {
        let mut h = axum::http::HeaderMap::new();
        if let Some(xff) = self.forwarded_for() {
            h.insert("x-forwarded-for", xff.parse().unwrap());
        }
        h
    }
}

/// Trusts [`PROXY`] while it lives, under the process-wide trust lock.
struct TrustedProxy(#[allow(dead_code)] std::sync::MutexGuard<'static, ()>);

impl TrustedProxy {
    fn install() -> Self {
        let lock = crate::rate_limiter::proxy_trust_test_lock();
        crate::rate_limiter::install_proxy_trust(crate::rate_limiter::ProxyTrust {
            trust: true,
            cidrs: vec!["198.18.0.0/15".parse().unwrap()],
        });
        Self(lock)
    }
}

impl Drop for TrustedProxy {
    fn drop(&mut self) {
        crate::rate_limiter::uninstall_proxy_trust();
    }
}

/// What reached the handler: the verdict the authorization layer left.
/// A header, not the body: a HEAD answer has no body.
async fn probe(req: Request<Body>) -> Response {
    let outcome = if req.extensions().get::<AuthzDenied>().is_some() {
        "denied"
    } else {
        match req.extensions().get::<ListScope>() {
            Some(ListScope::Unrestricted) => "allowed unrestricted",
            Some(ListScope::Filtered { .. }) => "allowed filtered",
            None => "allowed",
        }
    };
    [("x-outcome", outcome)].into_response()
}

async fn live(index: Arc<IamIndex>, method: &Method, uri: &str, ak: &str, from: From) -> String {
    let app = Router::new()
        .fallback(probe)
        .layer(from_fn(crate::iam::authorization_middleware))
        .layer(from_fn_with_state(index, sigv4))
        .layer(from_fn(crate::admission::admission_middleware))
        .layer(axum::Extension(chain()))
        .layer(from_fn(peer));
    let mut req = Request::builder()
        .method(method)
        .uri(uri)
        .header("authorization", "AWS4-HMAC-SHA256 Credential=x")
        .header("x-test-ak", ak)
        .body(Body::empty())
        .unwrap();
    req.headers_mut().extend(from.headers());
    if let Some(p) = from.peer() {
        req.headers_mut()
            .insert("x-test-peer", p.to_string().parse().unwrap());
    }
    let resp = app.oneshot(req).await.unwrap();
    match resp.headers().get("x-outcome") {
        Some(v) => v.to_str().unwrap().to_string(),
        // Only the admission block answers without the probe or the SigV4 step.
        None if resp.status() == StatusCode::FORBIDDEN => "admission".into(),
        None => format!("status {}", resp.status()),
    }
}

fn traced(
    index: &IamIndex,
    id: i64,
    method: &Method,
    path: &str,
    query: &str,
    from: From,
) -> String {
    // What the trace handler does with no `source_ip`.
    let ip = super::trace::trace_source_ip(None, &from.headers(), from.peer());
    let owned = crate::admission::middleware::OwnedRequestInfo::from_raw(
        method.as_str(),
        path,
        query,
        true,
        ip,
    );
    let decision = crate::admission::evaluate(&chain().load_full(), &owned.as_ref());
    let query = (!query.is_empty()).then_some(query);
    let t = trace_iam(&decision, index, id, method, path, query, ip).unwrap();
    match (t.stage, t.allowed, t.list_scope) {
        ("admission", ..) => "admission".into(),
        ("identity", ..) => "user_disabled".into(),
        (_, false, _) => "denied".into(),
        (_, true, Some(scope)) => format!("allowed {scope}"),
        (_, true, None) => "allowed".into(),
    }
}

fn both(
    users: Vec<IamUser>,
    groups: Vec<Group>,
    id: i64,
    method: &Method,
    path: &str,
    query: &str,
    from: From,
) -> (String, String) {
    let index = Arc::new(IamIndex::from_users_and_groups(users, groups));
    let ak = format!("AKTRACE{id}");
    let uri = if query.is_empty() {
        path.to_string()
    } else {
        format!("{path}?{query}")
    };
    let rt = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    let live = rt.block_on(live(index.clone(), method, &uri, &ak, from));
    (live, traced(&index, id, method, path, query, from))
}

const LAN: &str = "192.168.1.5";
const OFFICE: &str = "10.1.2.3";
const OUTSIDE: &str = "203.0.113.9";

/// A named case: users, method, path, query, client IP, the answer.
type Case<'a> = (
    &'a str,
    Vec<IamUser>,
    Method,
    &'a str,
    &'a str,
    From,
    &'a str,
);

/// The named cases of the epic, each with its known answer on both paths.
#[test]
fn trace_matches_live_on_the_named_cases() {
    let _trust = TrustedProxy::install();
    let ip = |s: &str| s.parse::<IpAddr>().unwrap();
    let reader = vec![
        rule("Allow", &["read", "list"], "b1/*", None),
        rule("Deny", &["read"], "b1/secret/*", None),
    ];
    let narrow = vec![rule("Allow", &["read", "list"], "b1/a/*", None)];
    let ip_admin = vec![rule("Allow", &["*"], "*", Some("IpAddress 10.0.0.0/8"))];
    let cases: Vec<Case> = vec![
        (
            "allow",
            vec![user(1, true, reader.clone(), vec![])],
            Method::GET,
            "/b1/a/x",
            "",
            From::Direct(OFFICE),
            "allowed",
        ),
        (
            "explicit deny",
            vec![user(1, true, reader.clone(), vec![])],
            Method::GET,
            "/b1/secret/y",
            "",
            From::Direct(OFFICE),
            "denied",
        ),
        (
            "no allow",
            vec![user(1, true, reader.clone(), vec![])],
            Method::PUT,
            "/b1/a/x",
            "",
            From::Direct(OFFICE),
            "denied",
        ),
        (
            "list whole",
            vec![user(1, true, reader.clone(), vec![])],
            Method::GET,
            "/b1",
            "list-type=2",
            From::Direct(OFFICE),
            "allowed filtered",
        ),
        (
            "list filtered",
            vec![user(1, true, narrow, vec![])],
            Method::GET,
            "/b1",
            "list-type=2&prefix=",
            From::Direct(OFFICE),
            "allowed filtered",
        ),
        (
            "admin, IP in",
            vec![user(1, true, ip_admin.clone(), vec![])],
            Method::PUT,
            "/b9",
            "",
            From::Direct(OFFICE),
            "allowed",
        ),
        (
            "admin, IP out",
            vec![user(1, true, ip_admin.clone(), vec![])],
            Method::PUT,
            "/b9",
            "",
            From::Direct(OUTSIDE),
            "denied",
        ),
        (
            "disabled",
            vec![user(1, false, reader.clone(), vec![])],
            Method::GET,
            "/b1/a/x",
            "",
            From::Direct(OFFICE),
            "user_disabled",
        ),
        (
            "admission deny",
            vec![user(1, true, reader.clone(), vec![])],
            Method::GET,
            "/b2/k",
            "",
            From::Direct(LAN),
            "admission",
        ),
        (
            "admin, no client address",
            vec![user(1, true, ip_admin.clone(), vec![])],
            Method::PUT,
            "/b9",
            "",
            From::Missing(None),
            "denied",
        ),
        (
            "admin, IP in by a trusted proxy",
            vec![user(1, true, ip_admin.clone(), vec![])],
            Method::PUT,
            "/b9",
            "",
            From::Proxied(OFFICE),
            "allowed",
        ),
        (
            "admin, IP in spoofed by an untrusted peer",
            vec![user(1, true, ip_admin.clone(), vec![])],
            Method::PUT,
            "/b9",
            "",
            From::Spoofed(OFFICE),
            "denied",
        ),
        (
            "admission deny by a trusted proxy",
            vec![user(1, true, ip_admin.clone(), vec![])],
            Method::GET,
            "/b2/k",
            "",
            From::Proxied(LAN),
            "admission",
        ),
        (
            "s3:prefix LIST",
            vec![user(
                1,
                true,
                vec![rule(
                    "Allow",
                    &["list"],
                    "b1",
                    Some("StringLike s3:prefix a/*"),
                )],
                vec![],
            )],
            Method::GET,
            "/b1",
            "list-type=2&prefix=a/x",
            From::Direct(OFFICE),
            "allowed filtered",
        ),
        (
            "percent-encoded key under a Deny",
            vec![user(1, true, reader.clone(), vec![])],
            Method::GET,
            "/b1/secret%2Fy",
            "",
            From::Direct(OFFICE),
            "denied",
        ),
    ];
    for (name, users, method, path, query, from, want) in cases {
        let (live, trace) = both(users, vec![], 1, &method, path, query, from);
        assert_eq!((live.as_str(), trace.as_str()), (want, want), "{name}");
    }
    // A rule from a group decides, and the trace names the group.
    let index = IamIndex::from_users_and_groups(
        vec![user(1, true, vec![], vec![7])],
        vec![group(vec![rule("Allow", &["read"], "b1/*", None)])],
    );
    let t = trace_iam(
        &crate::admission::Decision::Continue { matched: None },
        &index,
        1,
        &Method::GET,
        "/b1/k",
        None,
        Some(ip(OFFICE)),
    )
    .unwrap();
    assert!(t.allowed);
    assert_eq!(
        serde_json::to_value(&t.rules[0].source).unwrap(),
        serde_json::json!({ "kind": "group", "id": 7, "name": "ops" })
    );
}

fn rule_strategy() -> impl Strategy<Value = Permission> {
    let effect = prop_oneof![3 => Just("Allow"), 1 => Just("Deny")];
    let actions =
        prop::sample::subsequence(vec!["read", "write", "delete", "list", "*", "admin"], 1..3);
    let resource = prop::sample::select(vec!["*", "b1/*", "b1/a/*", "b1/secret/*", "b2/*", "b1"]);
    let cond = prop::sample::select(vec![
        None,
        None,
        Some("IpAddress 10.0.0.0/8"),
        Some("NotIpAddress 10.0.0.0/8"),
        Some("StringLike s3:prefix a/*"),
        Some("StringEquals s3:prefix secret/"),
        Some("StringNotLike s3:prefix secret/*"),
    ]);
    (effect, actions, resource, cond).prop_map(|(e, a, r, c)| rule(e, &a, r, c))
}

fn request_strategy() -> impl Strategy<Value = (Method, String, String)> {
    let method = prop::sample::select(vec![
        Method::GET,
        Method::HEAD,
        Method::PUT,
        Method::DELETE,
        Method::POST,
    ]);
    let bucket = prop::sample::select(vec!["b1", "b2"]);
    let key = prop::sample::select(vec![
        "",
        "a/x",
        "secret/y",
        "z",
        "a%2Fx",
        "secret%2Fy",
        "%61/x",
        "a//x",
        "/secret/y",
    ]);
    let query = prop::sample::select(vec![
        "",
        "list-type=2",
        "prefix=a/",
        "prefix=secret/",
        "delete",
        "list-type=2&prefix=a/x",
        "list-type=2&prefix=a%2F",
        "prefix=secret%2F",
    ]);
    (method, bucket, key, query, any::<u8>()).prop_map(|(m, b, k, q, root)| {
        if root % 16 == 0 {
            return (Method::GET, "/".to_string(), String::new());
        }
        let path = if k.is_empty() {
            format!("/{b}")
        } else {
            format!("/{b}/{k}")
        };
        (m, path, q.to_string())
    })
}

fn from_strategy() -> impl Strategy<Value = From> {
    let ip = prop::sample::select(vec![LAN, OFFICE, OUTSIDE]);
    let xff = prop::option::of(prop::sample::select(vec![LAN, OFFICE]));
    prop_oneof![
        3 => ip.clone().prop_map(From::Direct),
        2 => ip.clone().prop_map(From::Proxied),
        1 => ip.prop_map(From::Spoofed),
        1 => xff.prop_map(From::Missing),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(400))]
    /// trace == live over (user, action, bucket, key, IP).
    #[test]
    fn trace_equals_the_live_middleware(
        own in prop::collection::vec(rule_strategy(), 0..4),
        from_group in prop::collection::vec(rule_strategy(), 0..3),
        in_group in any::<bool>(),
        enabled in prop::bool::weighted(0.85),
        (method, path, query) in request_strategy(),
        from in from_strategy(),
    ) {
        let _trust = TrustedProxy::install();
        let groups = if in_group { vec![7] } else { vec![] };
        let (live, trace) = both(
            vec![user(1, enabled, own, groups), user(2, true, vec![], vec![])],
            vec![group(from_group)],
            1,
            &method,
            &path,
            &query,
            from,
        );
        prop_assert_eq!(live, trace, "{} {}?{} from {:?}", method, path, query, from);
    }
}
