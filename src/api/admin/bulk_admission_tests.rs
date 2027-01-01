// SPDX-License-Identifier: BUSL-1.1

//! A bulk actor meets every request-wide admission block per key.

use super::BulkActor;
use crate::admission::{AdmissionBlockSpec, AdmissionChain};
use crate::iam::{EmptyIamOutcome, IamIndex, IamState, IamUser, Permission, S3Action};
use std::sync::Arc;

fn chain(yaml: &str) -> Arc<AdmissionChain> {
    let blocks: Vec<AdmissionBlockSpec> = serde_yaml::from_str(yaml).expect("blocks");
    Arc::new(AdmissionChain::from_config_parts(
        &std::collections::BTreeMap::new(),
        &blocks,
    ))
}

fn iam() -> IamState {
    let user = IamUser {
        id: 1,
        name: "dana".into(),
        access_key_id: "AKDANA".into(),
        secret_access_key: "s".into(),
        enabled: true,
        created_at: String::new(),
        permissions: vec![Permission {
            id: 0,
            effect: "Allow".into(),
            actions: vec!["*".into()],
            resources: vec!["*".into()],
            conditions: None,
        }],
        group_ids: vec![],
        auth_source: "local".into(),
        iam_policies: vec![],
        mapped: Default::default(),
    };
    match IamIndex::build_iam_state(vec![user], vec![], EmptyIamOutcome::DenyAll) {
        IamState::Iam(index) => IamState::Iam(index.bound_for_tests()),
        other => other,
    }
}

const ACTIONS: [S3Action; 3] = [S3Action::Read, S3Action::Write, S3Action::Delete];

/// A block with no bucket, glob or method refuses every key of the actor.
#[test]
fn a_request_wide_block_refuses_every_key_of_a_bulk_actor() {
    let iam = iam();
    let ip = Some("10.1.2.3".parse().unwrap());
    for yaml in [
        "[{name: all, match: {}, action: deny}]",
        r#"[{name: by-ip, match: {source_ip_list: ["10.0.0.0/8"]}, action: deny}]"#,
    ] {
        let actor = BulkActor::for_user(&iam, "AKDANA", ip, &chain(yaml)).expect("dana");
        for action in ACTIONS {
            assert!(
                actor.check(action, "releases", "a.txt").is_err(),
                "{yaml}: {action:?} must be refused"
            );
        }
        assert!(
            !actor.may_list("releases", ""),
            "{yaml}: LIST must be refused"
        );
    }
}

/// A block on the HEAD method alone refuses no LIST: the S3 LIST line is a GET.
#[test]
fn a_bulk_list_is_judged_as_the_s3_list_line() {
    let iam = iam();
    let c =
        chain("[{name: no-head, match: {method: [HEAD]}, action: {type: reject, status: 429}}]");
    let actor = BulkActor::for_user(&iam, "AKDANA", None, &c).expect("dana");
    assert!(actor.may_list("releases", ""));
    assert!(actor.may_list("releases", "team/"));
}

/// A job principal with no source IP meets the IP list of a deny block.
#[test]
fn a_job_without_a_source_ip_meets_a_deny_block_with_an_ip_list() {
    let iam = iam();
    let c = chain(r#"[{name: by-ip, match: {source_ip_list: ["10.0.0.0/8"]}, action: deny}]"#);
    let principal = crate::maintenance::principal::Principal::User {
        user: crate::iam::user_ref::UserRef::bound_for_tests(1),
        client_ip: None,
    };
    let actor = BulkActor::for_principal(&iam, &principal, &c).expect("dana");
    for action in ACTIONS {
        assert!(
            actor.check(action, "releases", "a.txt").is_err(),
            "{action:?}"
        );
    }
}
