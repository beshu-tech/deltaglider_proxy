// SPDX-License-Identifier: BUSL-1.1

//! The delta fast path in two phases, ordered by ownership.
//!
//! [`acquire`] runs with no lock: it decides, reserves memory and spool
//! with try-only calls, and reads the stored delta (and the reference to
//! seed) into memory (a body up to the spool threshold) or spool files. A
//! refused or never-fitting reservation answers [`Acquire::Fallback`]: the
//! caller copies the normal way, as for every copy that the fast path does
//! not take. [`with_transfer_lock`] then takes the object lock and runs the
//! commit in the commit scope, where no spool or codec budget waits.

use super::*;
use crate::deltaglider::memory_budget::MemoryPermit;
use crate::deltaglider::spool::{Spool, SpoolBudget, SpoolReservation};
use crate::storage::{StorageError, StoredObject};
use crate::types::{FileMetadata, ObjectKey, StorageInfo};

/// Nothing reserved and no lock held: the state of a transfer at its entry.
/// Made only at the entry points (`copy_attempt`, `client_delta_copy`).
///
/// ```compile_fail
/// let _ = deltaglider_proxy::transfer::fast_path::TransferSlot { _private: () };
/// ```
pub(crate) struct TransferSlot {
    _private: (),
}

impl TransferSlot {
    pub(super) fn new() -> Self {
        Self { _private: () }
    }
}

/// One stored blob that a transfer holds: in memory under a memory
/// permit, or a spool file of the transfer's reservation.
pub(crate) enum RawBody {
    Memory {
        data: crate::storage::SmallBody,
        _permit: MemoryPermit,
    },
    Spooled {
        file: Spool,
        len: u64,
    },
}

impl RawBody {
    fn len(&self) -> u64 {
        match self {
            RawBody::Memory { data, .. } => data.len() as u64,
            RawBody::Spooled { len, .. } => *len,
        }
    }

    /// The write body: the shared buffer, or the file with the reservation.
    fn put_body<'a>(&'a self, spool: SpoolBudget<'a>) -> crate::storage::PutBody<'a> {
        match self {
            RawBody::Memory { data, .. } => crate::storage::PutBody::Bytes(data.clone()),
            RawBody::Spooled { file, .. } => crate::storage::PutBody::File {
                path: file.path(),
                spool,
            },
        }
    }
}

/// What the transfer holds once acquired: the bodies and the one spool
/// reservation that their files and their writes' temp files share.
struct Held {
    delta: RawBody,
    reference: Option<(RawBody, FileMetadata)>,
    reservation: Option<SpoolReservation>,
}

impl Held {
    fn spool<'a>(&'a self, engine: &'a DynEngine) -> SpoolBudget<'a> {
        SpoolBudget::new(engine.spool_dir(), None, self.reservation.as_ref())
    }
}

/// The facts the commit needs, decided before the lock.
struct Plan {
    src: SrcDeltaFacts,
    src_delta_size: u64,
    /// The shipped delta's metadata.
    meta: FileMetadata,
    dest_prefix: String,
    dest_filename: String,
}

/// A transfer that holds its bodies and reservations, and no lock.
///
/// ```compile_fail
/// fn f(a: &deltaglider_proxy::transfer::fast_path::Acquired) { let _ = a.clone(); }
/// ```
pub(crate) struct Acquired {
    slot: TransferSlot,
    held: Held,
    plan: Plan,
}

/// [`acquire`]'s answer.
pub(crate) enum Acquire {
    Ready(Box<Acquired>),
    /// The fast path does not apply, or a budget refused: copy the normal way.
    Fallback(TransferSlot),
    /// The destination fails the precondition of the lock kind; nothing read.
    Refused(crate::deltaglider::ConditionalError),
}

/// A transfer under its object lock: owns the lock and what it acquired.
/// It moves into the commit task, so a cut caller cannot free what the
/// task writes from.
pub(crate) struct Committing {
    lock: CopyLock,
    held: Held,
    plan: Plan,
}

/// The phase-2 answer of a copy.
pub(crate) enum Shipped {
    Done(Box<ShippedDelta>),
    /// The locked decision differs from the pre-lock one: drop the lock
    /// and copy the normal way.
    Replan,
}

/// The lock of [`with_transfer_lock`].
#[derive(Clone, Copy)]
pub(crate) enum LockKind<'a> {
    /// Any destination (`lock_object_write`).
    Overwrite,
    /// Only an absent destination (If-None-Match: *).
    IfAbsent,
    /// A client CopyObject's preconditions.
    Client(&'a crate::deltaglider::Precondition),
}

impl LockKind<'_> {
    /// The precondition that the lock judges; `None` for an overwrite.
    fn precondition(&self) -> Option<crate::deltaglider::Precondition> {
        match self {
            LockKind::Overwrite => None,
            LockKind::IfAbsent => Some(crate::deltaglider::Precondition {
                if_match: None,
                if_none_match: Some(s3s::dto::ETagCondition::Any),
            }),
            LockKind::Client(p) => Some((*p).clone()),
        }
    }
}

/// Take the destination's object lock and run `f` with it in the commit
/// scope. These are the fast path's only lock calls.
pub(crate) async fn with_transfer_lock<R, F, Fut>(
    engine: &DynEngine,
    request: &ObjectTransferRequest<'_>,
    acquired: Acquired,
    kind: LockKind<'_>,
    f: F,
) -> Result<(R, TransferSlot), crate::deltaglider::ConditionalError>
where
    F: FnOnce(Committing) -> Fut,
    Fut: std::future::Future<Output = R>,
{
    let (bucket, key, origin) = (
        request.destination_bucket,
        request.destination_key,
        request.origin,
    );
    let guard = match kind.precondition().as_ref() {
        None => {
            engine
                .lock_object_write(request.permit, bucket, key, origin)
                .await
        }
        Some(p) => {
            engine
                .lock_and_check(request.permit, bucket, key, p, origin)
                .await?
        }
    };
    let Acquired { slot, held, plan } = acquired;
    let committing = Committing {
        lock: Arc::new(guard),
        held,
        plan,
    };
    let out = crate::deltaglider::spool::commit_scope(f(committing)).await;
    Ok((out, slot))
}

/// The spool that a fast-path transfer reserves: every body that is not in
/// memory, plus the largest temp file that one of their writes needs (the
/// writes run one after the other). Pure.
pub(crate) fn plan_spool(bodies: &[BodyPlan]) -> u64 {
    let files = bodies.iter().filter(|b| !b.in_memory);
    let sum: u64 = files.clone().map(|b| b.bound).sum();
    sum + files.map(|b| b.write_extra).max().unwrap_or(0)
}

/// One body of [`plan_spool`].
#[derive(Debug, Clone, Copy)]
pub(crate) struct BodyPlan {
    /// The most bytes it can hold (its stored size).
    pub bound: u64,
    pub in_memory: bool,
    /// The temp file its write from a file needs at the destination.
    pub write_extra: u64,
}

/// A blob opened for the read, before its budget is known.
struct Opened {
    read: crate::storage::ObjectRead,
    memory: Option<MemoryPermit>,
}

/// Phase 1 of a fast-path copy: decide, reserve and read, with no lock.
pub(crate) async fn acquire(
    engine: &DynEngine,
    slot: TransferSlot,
    request: &ObjectTransferRequest<'_>,
    source_head: &FileMetadata,
    fields: DestinationFields,
    kind: LockKind<'_>,
) -> Result<Acquire, CopyError> {
    let fallback = |slot, reason: &str| {
        tracing::debug!(
            source = %format_args!("{}/{}", request.source_bucket, request.source_key),
            destination = %format_args!("{}/{}", request.destination_bucket, request.destination_key),
            "delta fast path falls back to the full copy: {reason}"
        );
        Ok(Acquire::Fallback(slot))
    };
    // A destination that fails the precondition costs no source read; the locked check decides.
    if let Some(p) = kind.precondition().as_ref() {
        let (bucket, key) = (request.destination_bucket, request.destination_key);
        if let Err(e) = engine.check_precondition(bucket, key, p).await {
            return Ok(Acquire::Refused(e));
        }
    }
    let StorageInfo::Delta {
        ref_sha256,
        delta_size,
        ..
    } = &source_head.storage_info
    else {
        return fallback(slot, "the source is not a delta");
    };
    let src_key = ObjectKey::parse(request.source_bucket, request.source_key);
    let mut src_ref_sha256 = ref_sha256.clone();
    // A lite-list stub may leave the hash empty: recover it, never ship without one.
    if src_ref_sha256.is_empty() {
        if let Ok(m) = engine
            .delta_meta(request.source_bucket, &src_key.prefix, &src_key.filename)
            .await
        {
            if let StorageInfo::Delta { ref_sha256, .. } = &m.storage_info {
                src_ref_sha256 = ref_sha256.clone();
            }
        }
    }
    if src_ref_sha256.is_empty() {
        return fallback(slot, "the source names no reference hash");
    }
    // The source's encryption markers go: the destination write re-stamps
    // its own iff it encrypts (a surviving marker corrupts the read).
    let src = SrcDeltaFacts {
        ref_sha256: src_ref_sha256.clone(),
        enc: enc_fingerprint(source_head),
    };
    let dest_key = ObjectKey::parse(request.destination_bucket, request.destination_key);
    let mut source_facts = source_head.clone();
    if let StorageInfo::Delta { ref_sha256, .. } = &mut source_facts.storage_info {
        ref_sha256.clone_from(&src_ref_sha256);
    }
    let Some(meta) = destination_metadata(&source_facts, &dest_key.filename, fields) else {
        return fallback(slot, "no destination metadata");
    };
    let dest_ref = match engine
        .reference_meta(request.destination_bucket, &dest_key.prefix)
        .await
    {
        Ok(meta) => meta.map(|m| DestRefFacts {
            file_sha256: m.file_sha256.clone(),
            enc: enc_fingerprint(&m),
        }),
        Err(_) => return fallback(slot, "the destination reference did not read"),
    };
    let seed = match can_delta_passthrough(&src, dest_ref.as_ref()) {
        DeltaPassthroughDecision::Fallback { .. } => {
            return fallback(slot, "the destination folder has another reference")
        }
        DeltaPassthroughDecision::SeedThenShip => true,
        DeltaPassthroughDecision::ShipVerbatim => false,
    };
    let delta = engine
        .open_raw_stream(
            request.source_bucket,
            &src_key.prefix,
            StoredObject::Delta(&src_key.filename),
        )
        .await?;
    // Generation pin: the metadata of the read must name the HEAD's generation.
    if !same_delta_generation(source_head, Some(&delta.metadata), *delta_size as usize) {
        return Err(CopyError::source_changed(format_args!(
            "{}/{} was overwritten after HEAD",
            request.source_bucket, request.source_key
        )));
    }
    let reference = if seed {
        let read = engine
            .open_raw_stream(
                request.source_bucket,
                &src_key.prefix,
                StoredObject::Reference,
            )
            .await?;
        if read.metadata.file_sha256 != src.ref_sha256 {
            return fallback(slot, "the source reference has another hash");
        }
        Some(read)
    } else {
        None
    };
    let held =
        match reserve_and_read(engine, request.destination_bucket, delta, reference, &src).await? {
            Ok(held) => held,
            Err(reason) => return fallback(slot, reason),
        };
    if held.delta.len() != *delta_size {
        return Err(CopyError::source_changed(format_args!(
            "{}/{} was overwritten after HEAD",
            request.source_bucket, request.source_key
        )));
    }
    Ok(Acquire::Ready(Box::new(Acquired {
        slot,
        held,
        plan: Plan {
            src,
            src_delta_size: *delta_size,
            meta,
            dest_prefix: dest_key.prefix,
            dest_filename: dest_key.filename,
        },
    })))
}

/// Reserve (try-only) and read the opened blobs. `Err(reason)`: a budget
/// refused, or the seed reference is not the one the delta needs.
async fn reserve_and_read(
    engine: &DynEngine,
    dest_bucket: &str,
    delta: crate::storage::ObjectRead,
    reference: Option<crate::storage::ObjectRead>,
    src: &SrcDeltaFacts,
) -> Result<Result<Held, &'static str>, CopyError> {
    let threshold = engine.spool_threshold();
    let open = |read: crate::storage::ObjectRead| {
        // The stored size bounds the plaintext: a seal only adds to it.
        let memory = (read.stored_total <= threshold)
            .then(|| engine.memory_budget().try_reserve(read.stored_total))
            .flatten();
        Opened { read, memory }
    };
    let delta = open(delta);
    let reference = reference.map(open);
    let facts: Vec<(u64, bool)> = std::iter::once(&delta)
        .chain(reference.as_ref())
        .map(|o| (o.read.stored_total, o.memory.is_some()))
        .collect();
    let mut bodies = Vec::new();
    for (bound, in_memory) in facts {
        let write_extra = if in_memory {
            0
        } else {
            let object = crate::deltaglider::ingest::Destination::Object;
            engine.storage_spool_extra(dest_bucket, object, bound).await
        };
        bodies.push(BodyPlan {
            bound,
            in_memory,
            write_extra,
        });
    }
    let spool = plan_spool(&bodies);
    let reservation = if spool == 0 {
        None
    } else {
        // A plan larger than the budget never fits: the normal path copies it.
        if spool > engine.spool_max_bytes() {
            return Ok(Err("the copy needs more spool than the whole budget"));
        }
        let Ok(admission) =
            engine.admit_new_spool_write(crate::deltaglider::spool::HeldSpool::NOTHING)
        else {
            return Ok(Err("the spool refuses new writes"));
        };
        match engine
            .reserve_ingest_spool(spool, admission, crate::deltaglider::SpoolWait::Now)
            .await
        {
            Ok(r) => Some(r),
            Err(_) => return Ok(Err("the spool has no room now")),
        }
    };
    let limit = crate::storage::SmallLimit::new(threshold);
    let delta_body = read_body(delta, reservation.as_ref(), None, limit).await?;
    let reference = match reference {
        Some(o) => {
            let ref_meta = o.read.metadata.clone();
            let body = read_body(o, reservation.as_ref(), Some(&src.ref_sha256), limit).await?;
            let Some(body) = body else {
                return Ok(Err("the source reference content has another hash"));
            };
            let mut ref_meta = ref_meta;
            strip_encryption_markers(&mut ref_meta.user_metadata);
            Some((body, ref_meta))
        }
        None => None,
    };
    let Some(delta) = delta_body else {
        return Ok(Err("the delta did not read"));
    };
    Ok(Ok(Held {
        delta,
        reference,
        reservation,
    }))
}

/// Read one opened blob into memory or a spool file of `reservation`,
/// capped at its stored size. `sha256`: the content hash it must have
/// (`None` from a mismatch).
async fn read_body(
    opened: Opened,
    reservation: Option<&SpoolReservation>,
    sha256: Option<&str>,
    limit: crate::storage::SmallLimit,
) -> Result<Option<RawBody>, CopyError> {
    let Opened { read, memory } = opened;
    let cap = read.stored_total;
    let mut stream = read.stream;
    let overrun = || CopyError::source_changed(format_args!("a stored blob grew during the copy"));
    let (body, hash) = match memory {
        Some(permit) => {
            // small: capped at the stored size, which is at most the spool threshold.
            let mut buf = BytesMut::with_capacity(cap as usize);
            while let Some(chunk) = stream.next().await {
                let chunk = chunk.map_err(|e| CopyError::storage("source read failed", e))?;
                if (buf.len() + chunk.len()) as u64 > cap {
                    return Err(overrun());
                }
                buf.extend_from_slice(&chunk);
            }
            let data = buf.freeze();
            let hash = sha256.map(|_| {
                use sha2::Digest;
                hex::encode(sha2::Sha256::digest(&data))
            });
            let data = limit
                .body(data)
                .map_err(|e| CopyError::storage("source read failed", e))?;
            let body = RawBody::Memory {
                data,
                _permit: permit,
            };
            (body, hash)
        }
        None => {
            let reservation = reservation.expect("a spooled body has a reservation");
            let file = reservation
                .file()
                .map_err(|e| CopyError::storage("spool file", StorageError::Io(e)))?;
            let need = if sha256.is_some() {
                crate::deltaglider::ingest::Sha256Need::Compute
            } else {
                crate::deltaglider::ingest::Sha256Need::Skip
            };
            let fill = file
                .fill_from_stream(&mut stream, cap, need)
                .await
                .map_err(|e| match e {
                    crate::deltaglider::spool::SpoolFillError::Source(e) => {
                        CopyError::storage("source read failed", e)
                    }
                    crate::deltaglider::spool::SpoolFillError::Write(e) => {
                        CopyError::storage("spool write failed", StorageError::Io(e))
                    }
                    crate::deltaglider::spool::SpoolFillError::Overrun { .. } => overrun(),
                })?;
            let hash = sha256.map(|_| fill.hashes.sha256().to_string());
            let body = RawBody::Spooled {
                file,
                len: fill.written,
            };
            (body, hash)
        }
    };
    if let (Some(want), Some(got)) = (sha256, hash) {
        if want != got {
            return Ok(None);
        }
    }
    Ok(Some(body))
}

/// Phase 2 of a fast-path copy, under the object lock: gate, prior read,
/// then the detached commit under the deltaspace lock. A failed copy keeps
/// what the caller's retry needs: nothing (it acquires again).
pub(crate) async fn ship(
    engine: &Arc<DynEngine>,
    committing: Committing,
    request: ObjectTransferRequest<'_>,
    source_head: &FileMetadata,
    known_prior: Option<&crate::deltaglider::CounterPrior>,
) -> Result<Shipped, CopyError> {
    // A destination key that its origin's write gate refuses fails the copy;
    // the raw writers below ask for the proof again.
    engine.gate_write(&committing.lock)?;
    let dest_bucket = request.destination_bucket.to_string();
    // The prior is read under the object lock and before the write.
    let counter_prior = match known_prior {
        Some(prior) => prior.clone(),
        None => {
            engine
                .fast_path_prior(&dest_bucket, request.destination_key)
                .await
        }
    };
    let counter_replaced = counter_prior.replaced();
    let counter_meta = committing.plan.meta.derive();
    let pin = pin_of(&request, source_head);
    let engine2 = engine.clone();
    let (shipped, committing): (Result<Option<u64>, CopyError>, Committing) =
        detached_commit(request.commit_count.clone(), pin, move |ticket| {
            async move {
                let c = committing;
                let out = commit_ship(&engine2, &ticket, &c, &dest_bucket, &counter_prior).await;
                (out, c)
            }
            .boxed()
        })
        .await;
    let Some(seeded_reference_bytes) = shipped? else {
        tracing::debug!(
            destination = %format_args!("{}/{}", request.destination_bucket, request.destination_key),
            "delta fast path falls back to the full copy: the destination reference changed before the lock"
        );
        return Ok(Shipped::Replan);
    };
    let plan = &committing.plan;
    // HEAD reports the LOGICAL size while the DG metadata is intact; a
    // backend that stripped it reports the raw delta size: accept that,
    // then re-stamp the metadata (heal).
    let dest = engine
        .delta_meta(
            request.destination_bucket,
            &plan.dest_prefix,
            &plan.dest_filename,
        )
        .await
        .map_err(|e| CopyError::storage("destination verify head failed", e))?;
    let accepted = verify_verdict(
        &dest,
        source_head.file_size as usize,
        Some(plan.src_delta_size),
        counter_meta.multipart_etag.as_deref(),
    )?;
    let src_delta_size = plan.src_delta_size;
    if accepted == VerifyAccepted::StrippedDelta {
        let at = (
            request.destination_bucket.to_string(),
            request.destination_key.to_string(),
        );
        let seen = (src_delta_size, dest.backend_version.clone());
        heal(
            engine,
            committing,
            request.commit_count.clone(),
            pin,
            at,
            counter_meta.derive(),
            seen,
        )
        .await;
    }
    let bytes_egress_saved = source_head.file_size.saturating_sub(src_delta_size);
    // Replication only: lifecycle transitions share this path.
    if request.operation == "replication" {
        if let Some(m) = engine.metrics() {
            m.replication_delta_passthrough_bytes_saved_total
                .inc_by(bytes_egress_saved);
        }
    }
    Ok(Shipped::Done(Box::new(ShippedDelta {
        outcome: ObjectTransferOutcome {
            bytes_copied: src_delta_size as usize,
            strategy: CopyStrategy::DeltaPassthrough,
            source_storage_label: "delta",
            source_file_size: source_head.file_size,
            bytes_egress_saved,
        },
        metadata: counter_meta,
        replaced: counter_replaced,
        seeded_reference_bytes,
    })))
}

/// The writes, under the deltaspace lock: re-read the destination
/// reference and re-run the same pure gate, seed from the held reference,
/// ship the held delta. `Ok(None)`: the decision changed (replan).
async fn commit_ship(
    engine: &Arc<DynEngine>,
    ticket: &CommitTicket,
    c: &Committing,
    dest_bucket: &str,
    counter_prior: &crate::deltaglider::CounterPrior,
) -> Result<Option<u64>, CopyError> {
    let plan = &c.plan;
    engine
        .with_dest_prefix_lock(dest_bucket, &plan.dest_prefix, || async move {
            // A failed read is not "no reference": seeding on it would
            // overwrite a live reference.bin.
            let dest_ref = match engine.reference_meta(dest_bucket, &plan.dest_prefix).await {
                Ok(meta) => meta.map(|m| DestRefFacts {
                    file_sha256: m.file_sha256.clone(),
                    enc: enc_fingerprint(&m),
                }),
                Err(_) => return Ok(None),
            };
            let seed = match can_delta_passthrough(&plan.src, dest_ref.as_ref()) {
                DeltaPassthroughDecision::Fallback { .. } => return Ok(None),
                DeltaPassthroughDecision::SeedThenShip => true,
                DeltaPassthroughDecision::ShipVerbatim => false,
            };
            let gate = engine.gate_write(&c.lock)?;
            let spool = c.held.spool(engine);
            let mut seeded = 0;
            if seed {
                // The reference vanished since the pre-lock read: not held, replan.
                let Some((body, ref_meta)) = &c.held.reference else {
                    return Ok(None);
                };
                // A fenced, create-only PUT: MinIO ignores If-None-Match on
                // CopyObject, so a server-side copy cannot stand in for it.
                engine
                    .put_reference_raw(ticket, &gate, body.put_body(spool), ref_meta)
                    .await?;
                // Counted at its write: a ship that fails below leaves it.
                engine.record_seeded_reference(dest_bucket, body.len());
                seeded = body.len();
            }
            engine
                .put_delta_raw(
                    ticket,
                    &gate,
                    c.held.delta.put_body(spool),
                    &plan.meta,
                    counter_prior,
                )
                .await?;
            // The fast path bypasses the store: it records its commit here.
            engine.record_fast_path_copy(&c.lock, dest_bucket, counter_prior, &plan.meta, 0);
            Ok(Some(seeded))
        })
        .await
}

/// Re-stamp a destination delta whose DG metadata the backend stripped,
/// from the HELD delta: under the deltaspace lock, only while the key is
/// still the object the verify saw (`seen`: raw size and backend version).
/// Best-effort: the object is present and byte-correct either way.
async fn heal(
    engine: &Arc<DynEngine>,
    committing: Committing,
    count: crate::maintenance::gate::Counted,
    pin: Option<chrono::DateTime<chrono::Utc>>,
    (bucket, key): (String, String),
    meta: FileMetadata,
    seen: (u64, Option<String>),
) {
    let engine = engine.clone();
    detached_commit(count, pin, move |ticket| {
        async move {
            let c = committing;
            let plan = &c.plan;
            let (bucket, key, meta) = (&bucket, &key, &meta);
            let (engine, ticket, c, seen) = (&engine, &ticket, &c, &seen);
            engine
                .with_dest_prefix_lock(bucket, &plan.dest_prefix, || async move {
                    match engine
                        .delta_meta(bucket, &plan.dest_prefix, &plan.dest_filename)
                        .await
                    {
                        Ok(m) if m.file_size == seen.0 && m.backend_version == seen.1 => {}
                        _ => return, // changed or healed under us
                    }
                    let gate = match engine.gate_write(&c.lock) {
                        Ok(gate) => gate,
                        Err(e) => {
                            warn!("heal: dest key {bucket}/{key} is refused: {e}");
                            return;
                        }
                    };
                    let body = c.held.delta.put_body(c.held.spool(engine));
                    // A re-stamp of a stored delta: no read says the passthrough form is absent.
                    let prior = crate::deltaglider::CounterPrior::Unknown;
                    match engine
                        .put_delta_raw(ticket, &gate, body, meta, &prior)
                        .await
                    {
                        Ok(_) => info!("heal: re-stamped stripped DG metadata on {bucket}/{key}"),
                        Err(e) => {
                            warn!(
                                "heal: could not re-stamp stripped dest delta {bucket}/{key}: {e}"
                            )
                        }
                    }
                })
                .await;
        }
        .boxed()
    })
    .await;
}

/// Re-stamp the stored delta at the request's destination from a held copy
/// of itself, as the fast path's heal does after a ship (tests).
#[cfg(any(test, feature = "test-support"))]
pub(crate) async fn heal_in_place(
    engine: &Arc<DynEngine>,
    request: ObjectTransferRequest<'_>,
    head: &FileMetadata,
) -> Result<(), CopyError> {
    // The held copy is the destination's own stored delta.
    let request = ObjectTransferRequest {
        source_bucket: request.destination_bucket,
        source_key: request.destination_key,
        ..request
    };
    let fields = DestinationFields {
        content_type: head.content_type.clone(),
        user_metadata: head.user_metadata.clone(),
        multipart_etag: head.multipart_etag.clone(),
        passthrough_reason: None,
    };
    let Acquire::Ready(acquired) = acquire(
        engine,
        TransferSlot::new(),
        &request,
        head,
        fields,
        LockKind::Overwrite,
    )
    .await?
    else {
        return Err(CopyError::new(CopyClass::Permanent, "no fast path"));
    };
    let dest = &acquired.plan;
    let seen = engine
        .delta_meta(
            request.destination_bucket,
            &dest.dest_prefix,
            &dest.dest_filename,
        )
        .await
        .map_err(|e| CopyError::storage("head", e))?;
    let seen = (seen.file_size, seen.backend_version);
    let at = (
        request.destination_bucket.to_string(),
        request.destination_key.to_string(),
    );
    let meta = head.derive();
    let count = request.commit_count.clone();
    with_transfer_lock(engine, &request, *acquired, LockKind::Overwrite, |c| {
        heal(engine, c, count, None, at, meta, seen)
    })
    .await
    .map_err(|e| CopyError::new(CopyClass::Permanent, format!("{e:?}")))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;
    use crate::deltaglider::DeltaGliderEngine;
    use crate::maintenance::gate::{Admitted, NO_GATE_FOR_TEST};
    use crate::storage::DynStorageBackend;

    const KIB: usize = 1024;

    /// A filesystem engine with buckets `src` and `dst`, a spool threshold
    /// of `threshold` and a spool budget of `spool`.
    async fn engine(dir: &std::path::Path, threshold: u64, spool: u64) -> Arc<DynEngine> {
        let data = dir.join("data");
        std::fs::create_dir_all(&data).unwrap();
        let backend: Box<DynStorageBackend<'static>> = DynStorageBackend::new_box(
            crate::storage::FilesystemBackend::new(crate::storage::marked_root(&data))
                .await
                .unwrap(),
        );
        let mut config = Config::default();
        config.tuning.spool_threshold_bytes = Some(threshold);
        let spool = crate::deltaglider::spool::SpoolDir::new(dir.join("spool"), spool).unwrap();
        let engine = Arc::new(
            DeltaGliderEngine::new_with_backend(Arc::new(backend), &config, None)
                .with_spool_dir(spool),
        );
        for b in ["src", "dst"] {
            // A second engine over the same data finds the buckets there.
            let _ = engine.create_bucket(b).await;
        }
        engine
    }

    /// Two versions of a poorly compressible object: the second is a delta.
    fn version(seed: u8, n: usize) -> Vec<u8> {
        let mut x: u32 = 0x9e37_79b9;
        let mut v: Vec<u8> = (0..n)
            .map(|_| {
                x ^= x << 13;
                x ^= x >> 17;
                x ^= x << 5;
                x as u8
            })
            .collect();
        for b in v.iter_mut().take(64) {
            *b = seed;
        }
        v
    }

    async fn seed_pair(engine: &DynEngine, n: usize) -> FileMetadata {
        for (key, seed) in [("p/a.zip", 1u8), ("p/b.zip", 2)] {
            let body = version(seed, n);
            let store = engine.store(
                Admitted::for_test(),
                "src",
                key,
                &body,
                None,
                Default::default(),
            );
            store.await.unwrap();
        }
        let head = engine.head("src", "p/b.zip").await.unwrap();
        assert!(head.is_delta(), "fixture: b.zip is a delta");
        head
    }

    fn request<'a>(source: &'a str, destination: &'a str) -> ObjectTransferRequest<'a> {
        ObjectTransferRequest {
            permit: Admitted::for_test(),
            source_bucket: "src",
            source_key: source,
            destination_bucket: "dst",
            destination_key: destination,
            provenance: None,
            strip_user_metadata_keys: &[],
            operation: "replication",
            upload_concurrency: None,
            keep_created_at: false,
            commit_count: &NO_GATE_FOR_TEST,
            origin: crate::types::WriteOrigin::Job,
        }
    }

    async fn acquire_for(engine: &DynEngine, head: &FileMetadata) -> Acquire {
        let request = request("p/b.zip", "p/b.zip");
        let fields = DestinationFields::of_transfer(&request, head);
        let acquire = acquire(
            engine,
            TransferSlot::new(),
            &request,
            head,
            fields,
            LockKind::Overwrite,
        );
        tokio::time::timeout(std::time::Duration::from_secs(10), acquire)
            .await
            .expect("acquire never waits")
            .unwrap()
    }

    /// Peak, not sum: the bodies in files add up, plus the largest temp
    /// file of one write; a body in memory needs no spool.
    #[test]
    fn the_spool_plan_is_the_files_plus_the_largest_write_temp() {
        let body = |bound, in_memory, write_extra| BodyPlan {
            bound,
            in_memory,
            write_extra,
        };
        let cases: &[(&[BodyPlan], u64)] = &[
            (&[], 0),
            (&[body(10, true, 0)], 0),
            (&[body(10, false, 0)], 10),
            (&[body(10, false, 12)], 22),
            (&[body(10, false, 12), body(100, false, 104)], 214),
            (&[body(10, true, 0), body(100, false, 104)], 204),
            (&[body(10, false, 12), body(100, true, 0)], 22),
        ];
        for (bodies, want) in cases {
            assert_eq!(plan_spool(bodies), *want, "{bodies:?}");
        }
    }

    /// A body above the threshold is a spool file; at most the threshold,
    /// it stays in memory.
    #[tokio::test]
    async fn a_body_above_the_threshold_is_read_into_a_spool_file() {
        let dir = tempfile::tempdir().unwrap();
        let engine = engine(dir.path(), 64 * KIB as u64, 64 << 20).await;
        let head = seed_pair(&engine, 512 * KIB).await;
        let Acquire::Ready(a) = acquire_for(&engine, &head).await else {
            panic!("the fast path applies");
        };
        assert!(
            matches!(a.held.delta, RawBody::Memory { .. }),
            "a small delta"
        );
        let Some((reference, _)) = &a.held.reference else {
            panic!("the destination has no reference: the copy seeds one");
        };
        assert!(
            matches!(reference, RawBody::Spooled { .. }),
            "a large reference"
        );
        assert_eq!(reference.len(), 512 * KIB as u64);
        assert!(a.held.reservation.is_some());
    }

    /// A full spool is a fallback at once, never a wait in the queue that
    /// client uploads use.
    #[tokio::test]
    async fn a_full_spool_falls_back_without_waiting() {
        let dir = tempfile::tempdir().unwrap();
        let engine = engine(dir.path(), 64 * KIB as u64, 64 << 20).await;
        let head = seed_pair(&engine, 512 * KIB).await;
        let mut all = Vec::new();
        while let Ok(r) = engine.spool_dir().try_reserve(1 << 20, 0) {
            all.push(r);
        }
        assert!(all.len() >= 32, "the fixture fills a free budget");
        assert!(matches!(
            acquire_for(&engine, &head).await,
            Acquire::Fallback(_)
        ));
    }

    /// A plan larger than the whole budget never fits: a fallback, not a
    /// reservation clamped to the budget.
    #[tokio::test]
    async fn a_plan_above_the_budget_falls_back() {
        let dir = tempfile::tempdir().unwrap();
        let writer = engine(dir.path(), 64 * KIB as u64, 64 << 20).await;
        let head = seed_pair(&writer, 3 << 20).await;
        let engine = engine(dir.path(), 64 * KIB as u64, 1 << 20).await;
        assert!(matches!(
            acquire_for(&engine, &head).await,
            Acquire::Fallback(_)
        ));
    }

    /// The seed is the reference the delta needs: content that does not
    /// hash to the recorded SHA-256 is a fallback, never a seed.
    #[tokio::test]
    async fn a_reference_with_other_content_is_never_seeded() {
        let dir = tempfile::tempdir().unwrap();
        let engine = engine(dir.path(), 64 * KIB as u64, 64 << 20).await;
        let head = seed_pair(&engine, 512 * KIB).await;
        let path = walkdir(dir.path().join("data/src"))
            .into_iter()
            .find(|p| p.file_name().is_some_and(|n| n == "reference.bin"))
            .expect("the source reference file");
        // In place: the stored metadata (xattr) stays, the bytes change.
        let mut bytes = std::fs::read(&path).unwrap();
        bytes[1000] ^= 0xff;
        std::fs::OpenOptions::new()
            .write(true)
            .open(&path)
            .and_then(|mut f| std::io::Write::write_all(&mut f, &bytes))
            .unwrap();
        assert!(matches!(
            acquire_for(&engine, &head).await,
            Acquire::Fallback(_)
        ));
    }

    fn walkdir(dir: std::path::PathBuf) -> Vec<std::path::PathBuf> {
        let mut out = Vec::new();
        for entry in std::fs::read_dir(&dir).unwrap().flatten() {
            let p = entry.path();
            if p.is_dir() {
                out.extend(walkdir(p));
            } else {
                out.push(p);
            }
        }
        out
    }

    /// The locked phase runs in the commit scope, inside a detached commit
    /// task too, where the spool's wait refuses at once.
    #[tokio::test]
    async fn the_locked_phase_runs_in_the_commit_scope_inside_its_task() {
        let dir = tempfile::tempdir().unwrap();
        let engine = engine(dir.path(), 64 * KIB as u64, 64 << 20).await;
        let head = seed_pair(&engine, 512 * KIB).await;
        let Acquire::Ready(a) = acquire_for(&engine, &head).await else {
            panic!("the fast path applies");
        };
        let gate = Arc::new(crate::maintenance::gate::WriteGate::new());
        let admitted = crate::maintenance::gate::admit_stores(Some(&gate), &["dst"]).unwrap();
        let count = crate::maintenance::gate::Counted::By(Arc::new(admitted.commit_count()));
        assert!(!crate::deltaglider::spool::in_commit_scope());
        let request = request("p/b.zip", "p/b.zip");
        let (inside, _slot) =
            with_transfer_lock(&engine, &request, *a, LockKind::Overwrite, |c| async move {
                let outer = crate::deltaglider::spool::in_commit_scope();
                let task = detached_commit(count, None, |_ticket| {
                    async move {
                        drop(c);
                        crate::deltaglider::spool::in_commit_scope()
                    }
                    .boxed()
                });
                (outer, task.await)
            })
            .await
            .unwrap();
        assert_eq!(inside, (true, true));
    }

    /// In the commit scope the spool's queue is never entered: a call is a
    /// bug of the caller (debug builds stop on it).
    #[cfg(debug_assertions)]
    #[tokio::test]
    #[should_panic(expected = "a spool wait under a transfer's lock")]
    async fn a_spool_wait_in_the_commit_scope_is_a_bug() {
        let dir = tempfile::tempdir().unwrap();
        let spool =
            crate::deltaglider::spool::SpoolDir::new(dir.path().join("s"), 1 << 20).unwrap();
        let wait = spool.reserve_beside(0, 4096);
        let _ = crate::deltaglider::spool::commit_scope(wait).await;
    }

    /// The heal writes only while the key is the object its verify saw.
    #[tokio::test]
    async fn the_heal_skips_a_destination_that_changed() {
        let dir = tempfile::tempdir().unwrap();
        let engine = engine(dir.path(), 64 * KIB as u64, 64 << 20).await;
        let head = seed_pair(&engine, 512 * KIB).await;
        let at = request("p/b.zip", "p/b.zip");
        let in_place = ObjectTransferRequest {
            destination_bucket: "src",
            ..at
        };
        let fields = DestinationFields::of_transfer(&in_place, &head);
        let Acquire::Ready(a) = acquire(
            &engine,
            TransferSlot::new(),
            &in_place,
            &head,
            fields,
            LockKind::Overwrite,
        )
        .await
        .unwrap() else {
            panic!("the fast path applies");
        };
        let before = engine.delta_meta("src", "p", "b.zip").await.unwrap();
        let seen = (before.file_size, Some("another version".to_string()));
        let target = ("src".to_string(), "p/b.zip".to_string());
        let meta = head.derive();
        with_transfer_lock(&engine, &in_place, *a, LockKind::Overwrite, |c| {
            heal(
                &engine,
                c,
                NO_GATE_FOR_TEST.clone(),
                None,
                target,
                meta,
                seen,
            )
        })
        .await
        .unwrap();
        let after = engine.delta_meta("src", "p", "b.zip").await.unwrap();
        assert_eq!(after.backend_version, before.backend_version, "no write");
    }

    /// Each engine bounds its in-memory bodies by its own threshold; a seal
    /// of an exactly-threshold body still fits.
    #[tokio::test]
    async fn in_memory_bodies_are_bounded_by_their_engine() {
        let dir = tempfile::tempdir().unwrap();
        let small = engine(&dir.path().join("a"), 4 * KIB as u64, 64 << 20).await;
        let large = engine(&dir.path().join("b"), 16 * KIB as u64, 64 << 20).await;
        let body = |n: usize| Bytes::from(vec![7u8; n]);
        assert!(small.small_body(body(4 * KIB)).is_ok());
        assert!(small.small_body(body(4 * KIB + 1)).is_err());
        assert!(large.small_body(body(4 * KIB + 1)).is_ok());
        let plain = small.small_body(body(4 * KIB)).unwrap();
        let sealed_len = crate::storage::encrypting::v2::stored_len(4 * KIB as u64).unwrap();
        let sealed = crate::storage::SmallBody::sealed(&plain, body(sealed_len as usize));
        assert!(sealed.is_ok());
        let over = crate::storage::SmallBody::sealed(&plain, body(sealed_len as usize + 1));
        assert!(over.is_err());
    }

    /// An exactly-threshold body stores from memory through a bucket that
    /// the proxy encrypts: its seal is larger than the threshold.
    #[tokio::test]
    async fn an_exactly_threshold_body_stores_encrypted() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("data");
        std::fs::create_dir_all(&data).unwrap();
        let fs = crate::storage::FilesystemBackend::new(crate::storage::marked_root(&data))
            .await
            .unwrap();
        let keys = Arc::new(arc_swap::ArcSwap::new(Arc::new(
            crate::storage::EncryptionConfig {
                key: Some(crate::storage::EncryptionKey::from_hex(&"ab".repeat(32)).unwrap()),
                key_id: Some("kid".into()),
                ..Default::default()
            },
        )));
        let backend: Box<DynStorageBackend<'static>> =
            DynStorageBackend::new_box(crate::storage::EncryptingBackend::new(fs, keys));
        let mut config = Config::default();
        config.tuning.spool_threshold_bytes = Some(64 * KIB as u64);
        let engine: Arc<DynEngine> = Arc::new(DeltaGliderEngine::new_with_backend(
            Arc::new(backend),
            &config,
            None,
        ));
        engine.create_bucket("b").await.unwrap();
        let body = vec![5u8; 64 * KIB];
        let stored = engine.store(
            Admitted::for_test(),
            "b",
            "x.jpg",
            &body,
            None,
            Default::default(),
        );
        stored.await.unwrap();
        assert_eq!(engine.retrieve("b", "x.jpg").await.unwrap().0, body);
    }
}
