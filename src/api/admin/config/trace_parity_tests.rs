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
        conditions: cond.map(|c| {
            let (op, net) = c.split_once(' ').unwrap();
            serde_json::json!({ op: { "aws:SourceIp": net } })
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

async fn peer(mut req: Request<Body>, next: Next) -> Response {
    let ip: IpAddr = req.headers()["x-test-ip"]
        .to_str()
        .unwrap()
        .parse()
        .unwrap();
    req.extensions_mut()
        .insert(ConnectInfo(SocketAddr::new(ip, 4000)));
    next.run(req).await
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

async fn live(index: Arc<IamIndex>, method: &Method, uri: &str, ak: &str, ip: IpAddr) -> String {
    let app = Router::new()
        .fallback(probe)
        .layer(from_fn(crate::iam::authorization_middleware))
        .layer(from_fn_with_state(index, sigv4))
        .layer(from_fn(crate::admission::admission_middleware))
        .layer(axum::Extension(chain()))
        .layer(from_fn(peer));
    let req = Request::builder()
        .method(method)
        .uri(uri)
        .header("authorization", "AWS4-HMAC-SHA256 Credential=x")
        .header("x-test-ak", ak)
        .header("x-test-ip", ip.to_string())
        .body(Body::empty())
        .unwrap();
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
    ip: IpAddr,
) -> String {
    let owned = crate::admission::middleware::OwnedRequestInfo::from_raw(
        method.as_str(),
        path,
        query,
        true,
        Some(ip),
    );
    let decision = crate::admission::evaluate(&chain().load_full(), &owned.as_ref());
    let query = (!query.is_empty()).then_some(query);
    let t = trace_iam(&decision, index, id, method, path, query, Some(ip)).unwrap();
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
    ip: IpAddr,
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
    let live = rt.block_on(live(index.clone(), method, &uri, &ak, ip));
    (live, traced(&index, id, method, path, query, ip))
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
    &'a str,
    &'a str,
);

/// The named cases of the epic, each with its known answer on both paths.
#[test]
fn trace_matches_live_on_the_named_cases() {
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
            OFFICE,
            "allowed",
        ),
        (
            "explicit deny",
            vec![user(1, true, reader.clone(), vec![])],
            Method::GET,
            "/b1/secret/y",
            "",
            OFFICE,
            "denied",
        ),
        (
            "no allow",
            vec![user(1, true, reader.clone(), vec![])],
            Method::PUT,
            "/b1/a/x",
            "",
            OFFICE,
            "denied",
        ),
        (
            "list whole",
            vec![user(1, true, reader.clone(), vec![])],
            Method::GET,
            "/b1",
            "list-type=2",
            OFFICE,
            "allowed filtered",
        ),
        (
            "list filtered",
            vec![user(1, true, narrow, vec![])],
            Method::GET,
            "/b1",
            "list-type=2&prefix=",
            OFFICE,
            "allowed filtered",
        ),
        (
            "admin, IP in",
            vec![user(1, true, ip_admin.clone(), vec![])],
            Method::PUT,
            "/b9",
            "",
            OFFICE,
            "allowed",
        ),
        (
            "admin, IP out",
            vec![user(1, true, ip_admin, vec![])],
            Method::PUT,
            "/b9",
            "",
            OUTSIDE,
            "denied",
        ),
        (
            "disabled",
            vec![user(1, false, reader.clone(), vec![])],
            Method::GET,
            "/b1/a/x",
            "",
            OFFICE,
            "user_disabled",
        ),
        (
            "admission deny",
            vec![user(1, true, reader, vec![])],
            Method::GET,
            "/b2/k",
            "",
            LAN,
            "admission",
        ),
    ];
    for (name, users, method, path, query, from, want) in cases {
        let (live, trace) = both(users, vec![], 1, &method, path, query, ip(from));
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
    let key = prop::sample::select(vec!["", "a/x", "secret/y", "z"]);
    let query = prop::sample::select(vec![
        "",
        "list-type=2",
        "prefix=a/",
        "prefix=secret/",
        "delete",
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
        from in prop::sample::select(vec![LAN, OFFICE, OUTSIDE]),
    ) {
        let groups = if in_group { vec![7] } else { vec![] };
        let (live, trace) = both(
            vec![user(1, enabled, own, groups), user(2, true, vec![], vec![])],
            vec![group(from_group)],
            1,
            &method,
            &path,
            &query,
            from.parse().unwrap(),
        );
        prop_assert_eq!(live, trace, "{} {}?{} from {}", method, path, query, from);
    }
}
