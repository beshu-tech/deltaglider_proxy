// SPDX-License-Identifier: BUSL-1.1

//! The truth table and a proptest of [`super::gate::verdict`].

use proptest::prelude::*;

use super::gate::{
    verdict, Access, BusyJob, GateFacts, RefusalReason, WriteKind, WriteRefusal, Writer,
};
use crate::coordination::atomicity::WriteBlock;

const WRITERS: [Writer; 3] = [Writer::Client, Writer::Admin, Writer::Background];
const ACCESSES: [Access; 3] = [
    Access::Read,
    Access::Write(WriteKind::Store),
    Access::Write(WriteKind::FreesSpace),
];

fn pending() -> WriteBlock {
    WriteBlock::Pending {
        backend: "b2".into(),
        unverified: None,
    }
}

fn read_only() -> WriteBlock {
    WriteBlock::ReadOnly {
        backend: "b2".into(),
    }
}

/// The facts with exactly the gate of `reason` on.
fn only(reason: RefusalReason) -> GateFacts {
    let mut f = GateFacts::default();
    let s = || Some("why".to_string());
    match reason {
        RefusalReason::Maintenance => {
            f.maintenance = Some(BusyJob {
                kind: "reencrypt".into(),
                waits_for_disk: false,
            })
        }
        RefusalReason::ReservedBucket => f.reserved = s(),
        RefusalReason::BackendUnavailable => f.unhealthy = s(),
        RefusalReason::WritesRefused => f.witness = s(),
        RefusalReason::EncryptionUnverified => f.atomic = Some(pending()),
        RefusalReason::ReadOnly => f.atomic = Some(read_only()),
        RefusalReason::ReplicationTargetOnly => f.target_only = s(),
        RefusalReason::UploadsPaused => f.disk = s(),
    }
    f
}

const REASONS: [RefusalReason; 8] = [
    RefusalReason::Maintenance,
    RefusalReason::ReservedBucket,
    RefusalReason::BackendUnavailable,
    RefusalReason::WritesRefused,
    RefusalReason::EncryptionUnverified,
    RefusalReason::ReadOnly,
    RefusalReason::ReplicationTargetOnly,
    RefusalReason::UploadsPaused,
];

/// The spec, one gate at a time: does `reason` refuse `writer` doing `access`?
fn applies(reason: RefusalReason, writer: Writer, access: Access) -> bool {
    let request = writer != Writer::Background;
    let write = matches!(access, Access::Write(_));
    let store = access == Access::Write(WriteKind::Store);
    match reason {
        RefusalReason::Maintenance => write,
        RefusalReason::ReservedBucket | RefusalReason::BackendUnavailable => request,
        RefusalReason::WritesRefused
        | RefusalReason::EncryptionUnverified
        | RefusalReason::ReadOnly => write,
        RefusalReason::ReplicationTargetOnly => request && write,
        RefusalReason::UploadsPaused => store,
    }
}

/// Every (writer, access) against each gate alone: the gate refuses with
/// its own reason exactly where the spec says, and passes everywhere else.
#[test]
fn each_gate_alone_refuses_exactly_where_it_applies() {
    let mut table = Vec::new();
    for reason in REASONS {
        for writer in WRITERS {
            for access in ACCESSES {
                let got = verdict("b", &only(reason), writer, access).err();
                let want = applies(reason, writer, access).then_some(reason);
                assert_eq!(
                    got.as_ref().map(WriteRefusal::reason_kind),
                    want,
                    "{reason:?} {writer:?} {access:?}"
                );
                table.push((reason, writer, access, want.is_some()));
            }
        }
    }
    // The rules a reader checks at a glance.
    let refused = |r, w, a| table.contains(&(r, w, a, true));
    for writer in WRITERS {
        for reason in REASONS {
            if !matches!(
                reason,
                RefusalReason::ReservedBucket | RefusalReason::BackendUnavailable
            ) {
                assert!(!refused(reason, writer, Access::Read), "a read: {reason:?}");
            }
        }
        let delete = Access::Write(WriteKind::FreesSpace);
        assert!(
            !refused(RefusalReason::UploadsPaused, writer, delete),
            "a delete: disk"
        );
    }
    for access in ACCESSES {
        assert!(!refused(
            RefusalReason::ReplicationTargetOnly,
            Writer::Background,
            access
        ));
        assert!(refused(
            RefusalReason::ReplicationTargetOnly,
            Writer::Client,
            Access::Write(WriteKind::Store)
        ));
    }
}

/// A job that waits for disk space lets a write that frees space pass, and
/// holds back a write that stores bytes.
#[test]
fn a_job_that_waits_for_disk_lets_only_deletes_pass() {
    let facts = GateFacts {
        maintenance: Some(BusyJob {
            kind: "migrate".into(),
            waits_for_disk: true,
        }),
        ..GateFacts::default()
    };
    for writer in WRITERS {
        assert_eq!(
            verdict("b", &facts, writer, Access::Write(WriteKind::FreesSpace)),
            Ok(())
        );
        assert!(
            verdict("b", &facts, writer, Access::Write(WriteKind::Store))
                .is_err_and(|r| r.is_maintenance())
        );
    }
}

/// A listed old name refuses every store, of every writer, and no read or delete.
#[test]
fn a_listed_old_name_refuses_stores_only() {
    let facts = GateFacts {
        reserved_name: Some("why".into()),
        ..GateFacts::default()
    };
    for writer in WRITERS {
        let store = verdict("b", &facts, writer, Access::Write(WriteKind::Store));
        assert!(
            store.is_err_and(|r| r.reason_kind() == RefusalReason::ReservedBucket),
            "{writer:?}"
        );
        for access in [Access::Read, Access::Write(WriteKind::FreesSpace)] {
            assert_eq!(verdict("b", &facts, writer, access), Ok(()), "{writer:?}");
        }
    }
}

fn arb_facts() -> impl Strategy<Value = GateFacts> {
    let s = || proptest::option::of(Just("why".to_string()));
    (
        proptest::option::of(any::<bool>()),
        s(),
        s(),
        s(),
        proptest::option::of(any::<bool>()),
        s(),
        s(),
    )
        .prop_map(
            |(m, reserved, unhealthy, witness, atomic, target_only, disk)| GateFacts {
                maintenance: m.map(|waits_for_disk| BusyJob {
                    kind: "reencrypt".into(),
                    waits_for_disk,
                }),
                reserved,
                unhealthy,
                witness,
                atomic: atomic.map(|ro| if ro { read_only() } else { pending() }),
                target_only,
                disk,
                ..GateFacts::default()
            },
        )
}

fn on(facts: &GateFacts, reason: RefusalReason, access: Access) -> bool {
    match reason {
        RefusalReason::Maintenance => facts
            .maintenance
            .as_ref()
            .is_some_and(|j| !(j.waits_for_disk && access == Access::Write(WriteKind::FreesSpace))),
        RefusalReason::ReservedBucket => facts.reserved.is_some(),
        RefusalReason::BackendUnavailable => facts.unhealthy.is_some(),
        RefusalReason::WritesRefused => facts.witness.is_some(),
        RefusalReason::EncryptionUnverified => {
            facts.atomic.as_ref().is_some_and(|b| !b.is_read_only())
        }
        RefusalReason::ReadOnly => facts.atomic.as_ref().is_some_and(WriteBlock::is_read_only),
        RefusalReason::ReplicationTargetOnly => facts.target_only.is_some(),
        RefusalReason::UploadsPaused => facts.disk.is_some(),
    }
}

proptest! {
    /// Several gates at once: the answer is the FIRST gate in the fixed
    /// order that is on and applies, and none when no gate does.
    #[test]
    fn the_first_gate_in_order_answers(
        facts in arb_facts(),
        w in 0usize..3,
        a in 0usize..3,
    ) {
        let (writer, access) = (WRITERS[w], ACCESSES[a]);
        let want = REASONS
            .into_iter()
            .find(|r| on(&facts, *r, access) && applies(*r, writer, access));
        let got = verdict("b", &facts, writer, access).err().map(|r| r.reason_kind());
        prop_assert_eq!(got, want);
    }
}

/// The list is in gate order and its names are distinct.
#[test]
fn the_reasons_are_one_ordered_list() {
    let mut sorted = REASONS;
    sorted.sort();
    assert_eq!(sorted, REASONS);
    let slugs: std::collections::BTreeSet<_> = REASONS.iter().map(|r| r.slug()).collect();
    assert_eq!(slugs.len(), REASONS.len());
}
