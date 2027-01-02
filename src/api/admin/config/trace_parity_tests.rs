// SPDX-License-Identifier: BUSL-1.1

//! The trace (#213, #220) equals the live request path: `trace_outcome`
//! against the production S3 router (`build_s3_router_with`, every layer,
//! the production s3s auth and access hook), over (user, request, auth, IP).

use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;

use axum::extract::ConnectInfo;
use axum::http::Method;
use proptest::prelude::*;
use tower::ServiceExt;

use super::trace::{trace_outcome, TraceInput, TraceOutcome, TraceStage, TraceState};
use crate::admission::AdmissionBlockSpec;
use crate::api::s3s_contract_tests::{self as contract, Auth, RawRequest, User};
use crate::iam::{Group, IamIndex, IamState, IamUser, Permission};

const ADMISSION: &str = r#"
- name: deny-lan-bkt2
  match:
    source_ip_list: ["192.168.0.0/16"]
    bucket: bkt2
  action: deny
"#;

/// The bucket with a public prefix.
const PUBLIC: &str = "bkt3";

const SIGNER: User = User {
    ak: "AKTRACE00000000000001",
    sk: "trace-secret-000000000000000000000001",
};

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

fn user(enabled: bool, permissions: Vec<Permission>, group_ids: Vec<i64>) -> IamUser {
    IamUser {
        id: 1,
        name: "u1".into(),
        access_key_id: SIGNER.ak.into(),
        secret_access_key: SIGNER.sk.into(),
        enabled,
        created_at: String::new(),
        permissions,
        group_ids,
        auth_source: "local".into(),
        iam_policies: Vec::new(),
        mapped: Default::default(),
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

/// The trusted reverse proxy of these tests (`DGP_TRUSTED_PROXY_CIDRS`).
const PROXY: &str = "198.18.0.1";
const LAN: &str = "192.168.1.5";
const OFFICE: &str = "10.1.2.3";
const OUTSIDE: &str = "203.0.113.9";

/// How the client address reaches the proxy.
#[derive(Debug, Clone, Copy)]
enum From {
    /// The TCP peer.
    Direct(&'static str),
    /// `X-Forwarded-For` from the trusted proxy.
    Proxied(&'static str),
    /// `X-Forwarded-For` from a peer that is not a trusted proxy.
    Spoofed(&'static str),
}

impl From {
    fn peer(self) -> IpAddr {
        match self {
            From::Direct(ip) => ip.parse().unwrap(),
            From::Proxied(_) => PROXY.parse().unwrap(),
            From::Spoofed(_) => OUTSIDE.parse().unwrap(),
        }
    }

    fn forwarded_for(self) -> Option<&'static str> {
        match self {
            From::Direct(_) => None,
            From::Proxied(ip) | From::Spoofed(ip) => Some(ip),
        }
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

/// How a request is signed.
#[derive(Debug, Clone, Copy)]
enum Signed {
    Header,
    /// The trace endpoint cannot send this with `user_id` (400); the stage functions can.
    Presigned,
    Unsigned,
}

/// The live answer: its status, and whether the request reached the operation.
#[derive(Debug, PartialEq, Eq)]
struct Live {
    status: u16,
    reached_operation: bool,
}

/// Whether the trace's outcome is the live answer.
fn agrees(trace: &TraceOutcome, live: &Live) -> bool {
    match (trace.stage, trace.status) {
        (TraceStage::Operation, None) => live.reached_operation,
        (_, Some(status)) => !live.reached_operation && status == live.status,
        (_, None) => false,
    }
}

async fn both(
    users: Vec<IamUser>,
    groups: Vec<Group>,
    method: Method,
    path_and_query: &str,
    signed: Signed,
    from: From,
    extra: &[(&str, &str)],
) -> Option<(TraceOutcome, Live)> {
    let iam_state = IamState::Iam(IamIndex::from_users_and_groups(users, groups));
    let iam: crate::iam::SharedIamState = Arc::new(arc_swap::ArcSwap::from_pointee(iam_state));
    let mut config = crate::config::Config::default();
    config.buckets.insert(
        PUBLIC.to_string(),
        crate::bucket_policy::BucketPolicyConfig {
            public_prefixes: vec!["open/".to_string()],
            ..Default::default()
        },
    );
    let blocks: Vec<AdmissionBlockSpec> = serde_yaml::from_str(ADMISSION).unwrap();
    let (router, _data) =
        contract::production_router(iam.clone(), &config, &blocks, Default::default(), 100).await;
    let auth = match signed {
        Signed::Header => Auth::V4Header(SIGNER, contract::EMPTY_SHA256),
        Signed::Presigned => Auth::V4Presigned(SIGNER),
        Signed::Unsigned => Auth::None,
    };
    let mut headers: Vec<(String, String)> = from
        .forwarded_for()
        .map(|ip| vec![("x-forwarded-for".to_string(), ip.to_string())])
        .unwrap_or_default();
    headers.extend(extra.iter().map(|(k, v)| (k.to_string(), v.to_string())));
    let mut request = contract::build(&RawRequest {
        method: method.clone(),
        path_and_query: path_and_query.to_string(),
        headers,
        body: Vec::new(),
        auth,
    })?;
    let (uri, wire_headers) = (request.uri().clone(), request.headers().clone());

    // What the trace handler does with no `source_ip`.
    let client_ip = super::trace::trace_source_ip(None, &wire_headers, Some(from.peer()));
    let iam_now = iam.load_full();
    let signer = match (signed, iam_now.as_ref()) {
        (Signed::Unsigned, _) => None,
        (_, IamState::Iam(index)) => index.get_by_id(1).cloned(),
        _ => None,
    };
    let chain = crate::admission::build_shared_chain_from_parts(&config.buckets, &blocks);
    let snapshot = crate::bucket_policy::PublicPrefixSnapshot::from_config(&config.buckets);
    let traced = trace_outcome(
        &TraceInput {
            method: &method,
            uri: &uri,
            headers: &wire_headers,
            client_ip,
            signer: signer.as_ref(),
            form_key: None,
        },
        &TraceState {
            chain: &chain.load_full(),
            snapshot: &snapshot,
            iam: &iam_now,
            locked: false,
            iam_confirmed: true,
            max_object_size: 1 << 20,
        },
    );

    let slot = contract::Slot::default();
    request.extensions_mut().insert(slot.clone());
    request
        .extensions_mut()
        .insert(ConnectInfo(SocketAddr::new(from.peer(), 4000)));
    let response = router.oneshot(request).await.unwrap();
    let seen = slot.0.lock().unwrap().take();
    let live = Live {
        status: response.status().as_u16(),
        reached_operation: seen.is_some_and(|s| s.hook_admitted),
    };
    Some((traced.outcome, live))
}

fn run_both(
    users: Vec<IamUser>,
    groups: Vec<Group>,
    method: Method,
    path_and_query: &str,
    signed: Signed,
    from: From,
) -> Option<(TraceOutcome, Live)> {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(both(
        users,
        groups,
        method,
        path_and_query,
        signed,
        from,
        &[],
    ))
}

/// A named case: user, method, path and query, signature, client, live status
/// (`None`: it reaches the operation).
type Case = (
    &'static str,
    IamUser,
    Method,
    &'static str,
    Signed,
    From,
    Option<u16>,
);

/// The named cases of the epics, each with its known live status.
#[test]
fn trace_matches_live_on_the_named_cases() {
    let _trust = TrustedProxy::install();
    let reader = vec![
        rule("Allow", &["read", "list"], "bkt1/*", None),
        rule("Deny", &["read"], "bkt1/secret/*", None),
    ];
    let ip_admin = vec![rule("Allow", &["*"], "*", Some("IpAddress 10.0.0.0/8"))];
    let office = From::Direct(OFFICE);
    let cases: Vec<Case> = vec![
        (
            "allow",
            user(true, reader.clone(), vec![]),
            Method::GET,
            "/bkt1/a/x",
            Signed::Header,
            office,
            None,
        ),
        (
            "explicit deny",
            user(true, reader.clone(), vec![]),
            Method::GET,
            "/bkt1/secret/y",
            Signed::Header,
            office,
            Some(403),
        ),
        (
            "no allow",
            user(true, reader.clone(), vec![]),
            Method::PUT,
            "/bkt1/a/x",
            Signed::Header,
            office,
            Some(403),
        ),
        (
            "list",
            user(true, reader.clone(), vec![]),
            Method::GET,
            "/bkt1?list-type=2",
            Signed::Header,
            office,
            None,
        ),
        (
            "admin, IP in",
            user(true, ip_admin.clone(), vec![]),
            Method::PUT,
            "/bkt9",
            Signed::Header,
            office,
            None,
        ),
        (
            "admin, IP out",
            user(true, ip_admin.clone(), vec![]),
            Method::PUT,
            "/bkt9",
            Signed::Header,
            From::Direct(OUTSIDE),
            Some(403),
        ),
        (
            "admin, IP in by a trusted proxy",
            user(true, ip_admin.clone(), vec![]),
            Method::PUT,
            "/bkt9",
            Signed::Header,
            From::Proxied(OFFICE),
            None,
        ),
        (
            "admin, IP in spoofed",
            user(true, ip_admin.clone(), vec![]),
            Method::PUT,
            "/bkt9",
            Signed::Header,
            From::Spoofed(OFFICE),
            Some(403),
        ),
        (
            "disabled",
            user(false, reader.clone(), vec![]),
            Method::GET,
            "/bkt1/a/x",
            Signed::Header,
            office,
            Some(403),
        ),
        (
            "admission deny",
            user(true, reader.clone(), vec![]),
            Method::GET,
            "/bkt2/k",
            Signed::Header,
            From::Direct(LAN),
            Some(403),
        ),
        (
            "unsigned",
            user(true, reader.clone(), vec![]),
            Method::GET,
            "/bkt1/a/x",
            Signed::Unsigned,
            office,
            Some(403),
        ),
        (
            "OPTIONS",
            user(true, reader.clone(), vec![]),
            Method::OPTIONS,
            "/bkt2/k",
            Signed::Unsigned,
            From::Direct(LAN),
            Some(200),
        ),
        (
            "HEAD /",
            user(true, reader.clone(), vec![]),
            Method::HEAD,
            "/",
            Signed::Unsigned,
            office,
            Some(200),
        ),
        (
            "public read",
            user(true, vec![], vec![]),
            Method::GET,
            "/bkt3/open/x",
            Signed::Unsigned,
            office,
            None,
        ),
        (
            "public ?acl",
            user(true, vec![], vec![]),
            Method::GET,
            "/bkt3/open/x?acl",
            Signed::Unsigned,
            office,
            Some(403),
        ),
        (
            "public HeadBucket",
            user(true, vec![], vec![]),
            Method::HEAD,
            "/bkt3",
            Signed::Unsigned,
            office,
            Some(403),
        ),
        (
            "public root list",
            user(true, vec![], vec![]),
            Method::GET,
            "/bkt3?list-type=2",
            Signed::Unsigned,
            office,
            Some(403),
        ),
        (
            "signed ?acl",
            user(true, reader.clone(), vec![]),
            Method::GET,
            "/bkt1/a/x?acl",
            Signed::Header,
            office,
            None,
        ),
    ];
    for (name, u, method, pq, signed, from, want) in cases {
        // The endpoint answers 400 to `user_id` with a presigned query.
        assert!(!matches!(signed, Signed::Presigned), "{name}");
        let (trace, live) = run_both(vec![u], vec![], method, pq, signed, from).expect(name);
        assert!(
            agrees(&trace, &live),
            "{name}: trace {trace:?}, live {live:?}"
        );
        match want {
            Some(status) => assert_eq!(live.status, status, "{name}: {live:?}"),
            None => assert!(live.reached_operation, "{name}: {live:?}"),
        }
    }
}

/// A browser opening the bare host: the trace and the live router both
/// answer the 302 to the UI before the signature check.
#[tokio::test]
async fn a_browser_navigation_to_the_root_is_traced_as_the_redirect() {
    let browser = [
        ("accept", "text/html,*/*;q=0.8"),
        ("sec-fetch-mode", "navigate"),
    ];
    let (trace, live) = both(
        vec![user(true, vec![], vec![])],
        vec![],
        Method::GET,
        "/",
        Signed::Unsigned,
        From::Direct(OFFICE),
        &browser,
    )
    .await
    .unwrap();
    assert_eq!(live.status, 302, "{live:?}");
    assert_eq!(trace.stage, TraceStage::Router, "{trace:?}");
    assert_eq!(trace.reason, "browser-root", "{trace:?}");
    assert!(agrees(&trace, &live), "trace {trace:?}, live {live:?}");
}

/// A rule from a group decides, and the trace names the group.
#[test]
fn the_trace_names_the_group_of_the_deciding_rule() {
    let index = IamIndex::from_users_and_groups(
        vec![user(true, vec![], vec![7])],
        vec![group(vec![rule("Allow", &["read"], "bkt1/*", None)])],
    );
    let signer = index.get_by_id(1).cloned().unwrap();
    let iam = IamState::Iam(index);
    let mut headers = axum::http::HeaderMap::new();
    headers.insert(
        "authorization",
        format!(
            "AWS4-HMAC-SHA256 Credential={}/20260101/us-east-1/s3/aws4_request, SignedHeaders=host, Signature=0",
            SIGNER.ak
        )
        .parse()
        .unwrap(),
    );
    let buckets = std::collections::BTreeMap::new();
    let chain = crate::admission::build_shared_chain_from_parts(&buckets, &[]);
    let snapshot = crate::bucket_policy::PublicPrefixSnapshot::from_config(&buckets);
    let traced = trace_outcome(
        &TraceInput {
            method: &Method::GET,
            uri: &"/bkt1/k".parse().unwrap(),
            headers: &headers,
            client_ip: Some(OFFICE.parse().unwrap()),
            signer: Some(&signer),
            form_key: None,
        },
        &TraceState {
            chain: &chain.load_full(),
            snapshot: &snapshot,
            iam: &iam,
            locked: false,
            iam_confirmed: true,
            max_object_size: 1 << 20,
        },
    );
    let t = traced.iam.expect("a signer has an IAM trace");
    assert!(t.allowed);
    assert_eq!(
        serde_json::to_value(&t.rules[0].source).unwrap(),
        serde_json::json!({ "kind": "group", "id": 7, "name": "ops" })
    );
    assert_eq!(traced.outcome.stage, TraceStage::Operation);
}

fn rule_strategy() -> impl Strategy<Value = Permission> {
    let effect = prop_oneof![3 => Just("Allow"), 1 => Just("Deny")];
    let actions =
        prop::sample::subsequence(vec!["read", "write", "delete", "list", "*", "admin"], 1..3);
    let resource = prop::sample::select(vec![
        "*",
        "bkt1/*",
        "bkt1/a/*",
        "bkt1/secret/*",
        "bkt2/*",
        "bkt1",
    ]);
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

fn request_strategy() -> impl Strategy<Value = (Method, String)> {
    let method = prop::sample::select(vec![
        Method::GET,
        Method::HEAD,
        Method::PUT,
        Method::DELETE,
        Method::POST,
        Method::OPTIONS,
    ]);
    let bucket = prop::sample::select(vec!["bkt1", "bkt2", PUBLIC, "b1"]);
    let key = prop::sample::select(vec![
        "",
        "a/x",
        "secret/y",
        "open/x",
        "a%2Fx",
        "secret%2Fy",
        "%61/x",
        "a//x",
    ]);
    let query = prop::sample::select(vec![
        "",
        "list-type=2",
        "prefix=a/",
        "prefix=open/",
        "list-type=2&prefix=open/",
        "delete",
        "acl",
        "location",
        "versions",
        "uploads",
        "tagging",
    ]);
    (method, bucket, key, query, any::<u8>()).prop_map(|(m, b, k, q, root)| {
        if root % 12 == 0 {
            let m = if root % 24 == 0 {
                Method::HEAD
            } else {
                Method::GET
            };
            return (m, "/".to_string());
        }
        let path = if k.is_empty() {
            format!("/{b}")
        } else {
            format!("/{b}/{k}")
        };
        let pq = if q.is_empty() {
            path
        } else {
            format!("{path}?{q}")
        };
        (m, pq)
    })
}

fn signed_strategy() -> impl Strategy<Value = Signed> {
    prop_oneof![
        3 => Just(Signed::Header),
        1 => Just(Signed::Presigned),
        2 => Just(Signed::Unsigned),
    ]
}

fn from_strategy() -> impl Strategy<Value = From> {
    let ip = prop::sample::select(vec![LAN, OFFICE, OUTSIDE]);
    prop_oneof![
        3 => ip.clone().prop_map(From::Direct),
        2 => ip.clone().prop_map(From::Proxied),
        1 => ip.prop_map(From::Spoofed),
    ]
}

const CASES: u32 = 300;
/// A fixed sample: about 5% of random cases reach the operation, so a random seed gave 4 to 31.
const SEED: u64 = 12345;
const MIN_REACHED: u32 = 5;
const MIN_REFUSED: u32 = 100;
const MIN_STAGES: usize = 6;

/// trace == live over (user, request, signature, IP). A case that does not
/// build is skipped, so the test counts the cases that ran and needs most of them.
#[test]
fn trace_equals_the_live_router() {
    let ran = std::cell::Cell::new(0u32);
    let reached = std::cell::Cell::new(0u32);
    let refused = std::cell::Cell::new(0u32);
    let stages = std::cell::RefCell::new(std::collections::BTreeSet::<String>::new());
    let config = ProptestConfig {
        source_file: Some(file!()),
        rng_seed: proptest::test_runner::RngSeed::Fixed(SEED),
        ..ProptestConfig::with_cases(CASES)
    };
    let mut runner = proptest::test_runner::TestRunner::new(config);
    let strategy = (
        prop::collection::vec(rule_strategy(), 0..4),
        prop::collection::vec(rule_strategy(), 0..3),
        any::<bool>(),
        prop::bool::weighted(0.85),
        request_strategy(),
        signed_strategy(),
        from_strategy(),
    );
    runner
        .run(
            &strategy,
            |(own, from_group, in_group, enabled, (method, pq), signed, from)| {
                let _trust = TrustedProxy::install();
                let groups = if in_group { vec![7] } else { vec![] };
                if let Some((trace, live)) = run_both(
                    vec![user(enabled, own, groups)],
                    vec![group(from_group)],
                    method.clone(),
                    &pq,
                    signed,
                    from,
                ) {
                    ran.set(ran.get() + 1);
                    if live.reached_operation {
                        reached.set(reached.get() + 1);
                    } else {
                        refused.set(refused.get() + 1);
                    }
                    stages.borrow_mut().insert(format!("{:?}", trace.stage));
                    prop_assert!(
                        agrees(&trace, &live),
                        "{} {} {:?} from {:?}: trace {:?}, live {:?}",
                        method,
                        pq,
                        signed,
                        from,
                        trace,
                        live
                    );
                }
                Ok(())
            },
        )
        .unwrap();
    assert!(
        ran.get() >= CASES * 9 / 10,
        "only {} of {CASES} cases built a request",
        ran.get()
    );
    // Count the spread too: cases that reached the operation, cases refused
    // before it, and the distinct stages the traces ended at.
    println!(
        "parity: ran {} reached {} refused {} stages {:?}",
        ran.get(),
        reached.get(),
        refused.get(),
        stages.borrow()
    );
    assert!(
        reached.get() >= MIN_REACHED,
        "only {} reached the operation",
        reached.get()
    );
    assert!(
        refused.get() >= MIN_REFUSED,
        "only {} were refused",
        refused.get()
    );
    assert!(
        stages.borrow().len() >= MIN_STAGES,
        "only the stages {:?}",
        stages.borrow()
    );
}

/// The parity check fails on a trace that disagrees with the live answer.
#[test]
fn agrees_refuses_a_wrong_outcome() {
    let reached = Live {
        status: 501,
        reached_operation: true,
    };
    let refused = Live {
        status: 403,
        reached_operation: false,
    };
    let op = TraceOutcome {
        stage: TraceStage::Operation,
        status: None,
        reason: "GetObject".into(),
    };
    let denied = TraceOutcome {
        stage: TraceStage::Policy,
        status: Some(403),
        reason: "AccessDenied".into(),
    };
    assert!(agrees(&op, &reached) && agrees(&denied, &refused));
    assert!(!agrees(&op, &refused) && !agrees(&denied, &reached));
}
