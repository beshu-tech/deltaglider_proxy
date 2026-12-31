// SPDX-License-Identifier: BUSL-1.1

//! Every resource beyond the request line, and every actor with no request
//! line, meets the chain with the request's own facts.

use super::middleware::{admit, Admission, OwnedRequestInfo};
use super::{AdmissionChain, Decision, Effect, ResourceRules};
use crate::admission::spec::AdmissionBlockSpec;
use std::sync::Arc;

fn chain(blocks: &[&str]) -> Arc<AdmissionChain> {
    let blocks: Vec<AdmissionBlockSpec> = blocks
        .iter()
        .map(|b| serde_yaml::from_str(b).expect("block"))
        .collect();
    Arc::new(AdmissionChain::from_config_parts(
        &std::collections::BTreeMap::new(),
        &blocks,
    ))
}

fn line(method: &str, bucket: &str, key: &str, ip: Option<&str>) -> OwnedRequestInfo {
    OwnedRequestInfo {
        method: method.into(),
        bucket: bucket.into(),
        key: key.into(),
        list_prefix: String::new(),
        authenticated: true,
        source_ip: ip.map(|i| i.parse().unwrap()),
    }
}

/// The rules the middleware hands on.
fn rules_of(a: Admission) -> Option<ResourceRules> {
    Some(a.rules)
}

/// The rules of an actor with no request line (the admin bulk endpoints).
fn lineless(chain: Arc<AdmissionChain>, ip: Option<&str>) -> Option<ResourceRules> {
    Some(ResourceRules::lineless(
        chain,
        ip.map(|i| i.parse().unwrap()),
        true,
    ))
}

fn refused(d: &Decision) -> bool {
    matches!(d, Decision::Deny { .. } | Decision::Reject { .. })
}

const C1: &[&str] = &[
    "{name: puts, match: {method: [PUT]}, action: continue}",
    "{name: rest, match: {}, action: deny}",
];
const C2: &[&str] = &[
    "{name: dst, match: {bucket: dst}, action: continue}",
    "{name: rest, match: {}, action: deny}",
];
const C3: &[&str] = &[
    "{name: inbox, match: {path_glob: \"in/**\"}, action: continue}",
    "{name: rest, match: {}, action: deny}",
];
const C4: &[&str] = &[
    "{name: puts, match: {method: [PUT]}, action: continue}",
    "{name: by-ip, match: {source_ip_list: [\"10.0.0.0/8\"]}, action: deny}",
];
const P1: &[&str] = &[
    "{name: office, match: {source_ip_list: [\"10.0.0.0/8\"]}, action: continue}",
    "{name: rest, match: {}, action: deny}",
];
const P2: &[&str] = &[
    "{name: signed, match: {authenticated: true}, action: continue}",
    "{name: rest, match: {}, action: deny}",
];
const P3: &[&str] =
    &["{name: no-head, match: {method: [HEAD]}, action: {type: reject, status: 429}}"];
const P4: &[&str] = &["{name: no-head, match: {method: [HEAD]}, action: deny}"];

/// A copy source is read: the copy is admitted only when a GET of the source
/// is, also when no block names a bucket, a glob or a method.
#[test]
fn a_copy_source_meets_the_chain_as_a_get_of_it() {
    for (name, blocks) in [("C1", C1), ("C2", C2), ("C3", C3), ("C4", C4)] {
        let c = chain(blocks);
        let get = super::evaluator::evaluate(
            &c,
            &line("GET", "src", "secret/k", Some("10.1.2.3")).as_ref(),
        );
        assert!(refused(&get), "{name}: a GET of the source is refused");
        let copy = admit(&c, &line("PUT", "dst", "in/k", Some("10.1.2.3")));
        assert!(
            !refused(&copy.decision),
            "{name}: the copy line is admitted"
        );
        let rules = rules_of(copy);
        assert!(
            rules
                .as_ref()
                .and_then(|r| r.refusal(Effect::Read, "src", "secret/k"))
                .is_some(),
            "{name}: the copy source must be refused as its GET is"
        );
    }
}

/// An actor with no request line lists exactly what the S3 LIST line may.
#[test]
fn a_list_without_a_request_line_is_judged_as_the_s3_list_line() {
    for (name, blocks) in [("P3", P3), ("P4", P4), ("C3", C3), ("C1", C1)] {
        let c = chain(blocks);
        for prefix in ["", "in/", "other/"] {
            let mut s3 = line("GET", "b", "", Some("10.1.2.3"));
            s3.list_prefix = prefix.into();
            let s3_refused = refused(&super::evaluator::evaluate(&c, &s3.as_ref()));
            let rules = lineless(c.clone(), Some("10.1.2.3"));
            let bulk_refused = rules
                .as_ref()
                .and_then(|r| r.list_refusal("b", prefix))
                .is_some();
            assert_eq!(bulk_refused, s3_refused, "{name} prefix {prefix:?}");
        }
    }
}

/// The delta facts of a folder are withheld only when a key of it may be
/// refused to a read, walking the blocks in chain order.
#[test]
fn storage_facts_follow_the_chain_order() {
    let withheld = |blocks: &[&str], method: &str, ip: &str| {
        let a = admit(&chain(blocks), &line(method, "dst", "in/k", Some(ip)));
        assert!(!refused(&a.decision), "the request line is admitted");
        rules_of(a).is_some_and(|r| r.in_bucket("dst").may_refuse_in_folder("in/"))
    };
    assert!(
        withheld(C1, "PUT", "10.1.2.3"),
        "C1 refuses every read of the folder: no facts"
    );
    assert!(
        !withheld(P1, "GET", "10.1.2.3"),
        "P1 admits the reader first"
    );
    assert!(
        !withheld(P1, "PUT", "10.1.2.3"),
        "P1 admits the writer first"
    );
    assert!(
        !withheld(P2, "GET", "10.1.2.3"),
        "P2 admits a signed reader"
    );
}

/// An unknown source IP meets the IP list of a refusing block and not that
/// of an admitting block: both fail closed.
#[test]
fn a_missing_source_ip_fails_closed() {
    let blocklist =
        chain(&["{name: by-ip, match: {source_ip_list: [\"10.0.0.0/8\"]}, action: deny}"]);
    let a = admit(&blocklist, &line("GET", "b", "k", None));
    assert!(refused(&a.decision), "a blocklist refuses an unknown IP");
    let allowlist = chain(P1);
    let a = admit(&allowlist, &line("GET", "b", "k", None));
    assert!(
        refused(&a.decision),
        "an allowlist does not admit an unknown IP"
    );
    for c in [blocklist, allowlist] {
        let r = lineless(c, None);
        let r = r.as_ref();
        assert!(r.and_then(|r| r.refusal(Effect::Read, "b", "k")).is_some());
        assert!(r
            .and_then(|r| r.refusal(Effect::Delete, "b", "k"))
            .is_some());
        assert!(r.and_then(|r| r.list_refusal("b", "")).is_some());
    }
}

/// A request that carries no rules is refused at every reader.
#[test]
fn a_request_without_rules_is_refused() {
    let none = axum::http::Extensions::new();
    for effect in [Effect::Read, Effect::Write, Effect::Delete] {
        assert!(
            crate::s3_adapter_s3s::admission_refusal(&none, effect, "b", "k").is_some(),
            "{effect:?}"
        );
    }
}

const POOL: &[&str] = &[
    "{name: b0, match: {method: [PUT]}, action: continue}",
    "{name: b1, match: {}, action: deny}",
    "{name: b2, match: {source_ip_list: [\"10.0.0.0/8\"]}, action: deny}",
    "{name: b3, match: {source_ip_list: [\"10.0.0.0/8\"]}, action: continue}",
    "{name: b4, match: {bucket: src}, action: deny}",
    "{name: b5, match: {bucket: dst}, action: continue}",
    "{name: b6, match: {path_glob: \"secret/**\"}, action: deny}",
    "{name: b7, match: {method: [GET]}, action: {type: reject, status: 503}}",
    "{name: b8, match: {method: [HEAD]}, action: deny}",
    "{name: b9, match: {authenticated: true}, action: continue}",
    "{name: b10, match: {path_glob: \"secret/**\"}, action: continue}",
];

/// The blocks of `picks`, each pool entry at most once, in pick order.
fn pool_blocks(picks: Vec<usize>) -> Vec<&'static str> {
    let mut seen = std::collections::HashSet::new();
    picks
        .into_iter()
        .filter(|i| seen.insert(*i))
        .map(|i| POOL[i])
        .collect()
}

fn ips() -> impl proptest::strategy::Strategy<Value = Option<&'static str>> {
    proptest::prop_oneof![
        proptest::strategy::Just(Some("10.1.2.3")),
        proptest::strategy::Just(Some("192.0.2.1")),
        proptest::strategy::Just(None),
    ]
}

proptest::proptest! {
    /// Whatever the chain, an actor with no request line lists a prefix exactly when the S3 LIST line may.
    #[test]
    fn the_bulk_list_judgement_equals_the_s3_list_line(
        picks in proptest::collection::vec(0usize..POOL.len(), 0..5),
        ip in ips(),
        bucket in proptest::prop_oneof![
            proptest::strategy::Just("src"),
            proptest::strategy::Just("dst"),
        ],
        prefix in proptest::prop_oneof![
            proptest::strategy::Just(""),
            proptest::strategy::Just("in/"),
            proptest::strategy::Just("secret/"),
            proptest::strategy::Just("secret/x/"),
        ],
    ) {
        let blocks = pool_blocks(picks);
        let c = chain(&blocks);
        let mut s3 = line("GET", bucket, "", ip);
        s3.list_prefix = prefix.into();
        let s3_refused = refused(&super::evaluator::evaluate(&c, &s3.as_ref()));
        let bulk_refused = lineless(c, ip)
            .and_then(|r| r.list_refusal(bucket, prefix))
            .is_some();
        proptest::prop_assert_eq!(bulk_refused, s3_refused, "{:?} ip={:?} {}/{}", blocks, ip, bucket, prefix);
    }

    /// Whatever the chain, a folder that loses its storage facts holds a key that a GET refuses.
    #[test]
    fn withheld_storage_facts_mean_a_key_of_the_folder_is_refused_to_a_get(
        picks in proptest::collection::vec(0usize..POOL.len(), 0..5),
        ip in ips(),
        method in proptest::prop_oneof![
            proptest::strategy::Just("PUT"),
            proptest::strategy::Just("GET"),
        ],
        bucket in proptest::prop_oneof![
            proptest::strategy::Just("src"),
            proptest::strategy::Just("dst"),
        ],
        folder in proptest::prop_oneof![
            proptest::strategy::Just(""),
            proptest::strategy::Just("in/"),
            proptest::strategy::Just("secret/"),
        ],
    ) {
        let blocks = pool_blocks(picks);
        let c = chain(&blocks);
        let rules = ResourceRules::new(c, method, ip.map(|i| i.parse().unwrap()), true);
        if rules.in_bucket(bucket).may_refuse_in_folder(folder) {
            let refused_key = ["k", "a.zip", "x"]
                .iter()
                .any(|name| rules.refusal(Effect::Read, bucket, &format!("{folder}{name}")).is_some());
            proptest::prop_assert!(refused_key, "{:?} {} ip={:?} {}/{}", blocks, method, ip, bucket, folder);
        }
    }

    /// Whatever the chain, a copy that it admits reads only a source that a GET may read.
    #[test]
    fn an_admitted_copy_reads_only_what_a_get_may_read(
        picks in proptest::collection::vec(0usize..POOL.len(), 0..5),
        ip in proptest::prop_oneof![
            proptest::strategy::Just(Some("10.1.2.3")),
            proptest::strategy::Just(Some("192.0.2.1")),
            proptest::strategy::Just(None),
        ],
        key in proptest::prop_oneof![
            proptest::strategy::Just("secret/k"),
            proptest::strategy::Just("open/k"),
        ],
    ) {
        let blocks = pool_blocks(picks);
        let c = chain(&blocks);
        let copy = admit(&c, &line("PUT", "dst", "in/k", ip));
        let line_admitted = !refused(&copy.decision);
        let source_read = rules_of(copy)
            .and_then(|r| r.refusal(Effect::Read, "src", key))
            .is_none();
        if line_admitted && source_read {
            let get = super::evaluator::evaluate(&c, &line("GET", "src", key, ip).as_ref());
            proptest::prop_assert!(!refused(&get), "{blocks:?} ip={ip:?} key={key}: {get:?}");
        }
    }
}
