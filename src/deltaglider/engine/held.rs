// SPDX-License-Identifier: BUSL-1.1

//! Stored blobs that a server-side write holds before its lock: the one
//! place that reads a whole stored blob to write it again (the delta fast
//! path, the re-encrypt rewrites).
//!
//! A body up to the spool threshold sits in memory under a
//! [`MemoryPermit`]; a larger one, or one the memory budget refuses, is a
//! spool file of ONE reservation that also covers the temp file of its
//! write. Every reservation here is try-only: there is no waiting call, so
//! nothing here can wait under a lock. A caller that holds no lock retries
//! a busy budget with [`DeltaGliderEngine::reserve_holds_with_backoff`].

use super::*;
use crate::deltaglider::ingest::{BodyHashes, Sha256Need};
use crate::deltaglider::memory_budget::MemoryPermit;
use crate::deltaglider::spool::{Spool, SpoolBudget, SpoolFillError, SpoolReservation};
use crate::storage::{PutBody, SmallBody, SmallLimit};
use futures::StreamExt;

/// One stored blob that an operation holds: in memory under a memory
/// permit, or a spool file of the operation's reservation.
pub(crate) enum HeldBlob {
    Memory {
        data: SmallBody,
        _permit: MemoryPermit,
    },
    Spooled {
        file: Spool,
        len: u64,
    },
}

impl HeldBlob {
    pub(crate) fn len(&self) -> u64 {
        match self {
            HeldBlob::Memory { data, .. } => data.len() as u64,
            HeldBlob::Spooled { len, .. } => *len,
        }
    }

    pub(crate) fn in_memory(&self) -> bool {
        matches!(self, HeldBlob::Memory { .. })
    }

    /// The write body: the shared buffer, or the file with the reservation.
    pub(crate) fn put_body<'a>(&'a self, spool: SpoolBudget<'a>) -> PutBody<'a> {
        match self {
            HeldBlob::Memory { data, .. } => PutBody::Bytes(data.clone()),
            HeldBlob::Spooled { file, .. } => PutBody::File {
                path: file.path(),
                spool,
            },
        }
    }
}

/// One body of [`plan_spool`].
#[derive(Debug, Clone, Copy)]
pub(crate) struct BodyPlan {
    /// The most bytes it can hold.
    pub bound: u64,
    pub in_memory: bool,
    /// The temp file its write from a file needs at the destination.
    pub write_extra: u64,
}

/// The spool that a set of held bodies needs: every body that is not in
/// memory, plus the largest temp file that one of their writes needs (the
/// writes run one after the other). Pure.
pub(crate) fn plan_spool(bodies: &[BodyPlan]) -> u64 {
    let files = bodies.iter().filter(|b| !b.in_memory);
    let sum: u64 = files.clone().map(|b| b.bound).sum();
    sum + files.map(|b| b.write_extra).max().unwrap_or(0)
}

/// Pure: may `plan` spool bytes ever be reserved, in a budget of
/// `max_bytes` and a backend share of `share`? Above either, a reservation
/// would be clamped and the writes would over-commit the disk.
pub(crate) fn plan_fits(plan: u64, max_bytes: u64, share: Option<u64>) -> Result<(), String> {
    use crate::deltaglider::ingest::spool_admits;
    if !spool_admits(plan, max_bytes, 0) {
        return Err(format!(
            "it needs {plan} bytes of spool, above the whole spool budget \
             (DGP_SPOOL_MAX_BYTES = {max_bytes})"
        ));
    }
    if let Some(share) = share {
        if !spool_admits(plan, share, 0) {
            return Err(format!(
                "it needs {plan} bytes of spool, above the share of one backend ({share} bytes)"
            ));
        }
    }
    Ok(())
}

/// Why [`DeltaGliderEngine::reserve_holds`] took nothing.
#[derive(Debug)]
pub(crate) enum HoldError {
    /// Memory and spool are busy now: retry later, with no lock held.
    Busy(&'static str),
    /// The plan can never fit the spool (final).
    NeverFits(String),
    /// The disk gate refuses new spool writes (its `Overloaded`).
    Refused(EngineError),
}

/// The budget of a set of bodies, taken before they are read: a memory
/// permit per body that fits in memory, and one spool reservation.
pub(crate) struct Holds {
    permits: Vec<Option<MemoryPermit>>,
    bounds: Vec<u64>,
    reservation: Option<SpoolReservation>,
    limit: SmallLimit,
}

/// A body that [`Holds::read`] read, and its hashes when asked.
pub(crate) struct ReadBlob {
    pub blob: HeldBlob,
    pub hashes: Option<BodyHashes>,
}

/// Why [`Holds::read`] failed.
#[derive(Debug)]
pub(crate) enum ReadError {
    Source(StorageError),
    Spool(std::io::Error),
    /// The stream sent more than the bound: another version.
    Overrun,
}

/// The message of a budget that stayed busy through the backoff.
pub(crate) const BUDGET_BUSY: &str =
    "the spool or memory budget is busy; the item is retried later";

/// The backoff of a busy hold, taken with no lock held.
const BACKOFF_MS: [u64; 4] = [250, 500, 1000, 2000];

/// The sleeps between tries of a busy budget (about 3.75 s in all).
pub(crate) struct Backoff(std::slice::Iter<'static, u64>);

impl Backoff {
    pub(crate) fn new() -> Self {
        Self(BACKOFF_MS.iter())
    }

    /// Sleep before the next try; `false`: give up. In a commit scope (a
    /// lock is held) it never sleeps.
    pub(crate) async fn wait(&mut self) -> bool {
        if crate::deltaglider::spool::in_commit_scope() {
            return false;
        }
        match self.0.next() {
            Some(ms) => {
                tokio::time::sleep(std::time::Duration::from_millis(*ms)).await;
                true
            }
            None => false,
        }
    }
}

impl Holds {
    /// The reservation that the writes' temp files draw on.
    pub(crate) fn spool<'a>(
        &'a self,
        dir: &'a crate::deltaglider::spool::SpoolDir,
    ) -> SpoolBudget<'a> {
        SpoolBudget::new(dir, None, self.reservation.as_ref())
    }

    /// Whether any body takes a spool file (tests).
    #[cfg(test)]
    pub(crate) fn has_reservation(&self) -> bool {
        self.reservation.is_some()
    }

    /// Read body `i` from `stream`, capped at its bound: into memory under
    /// its permit, or into a spool file of the reservation. `hashes`: also
    /// compute its SHA-256 and MD5. A short stream gives a shorter body;
    /// the caller compares the length.
    pub(crate) async fn read(
        &mut self,
        i: usize,
        mut stream: crate::storage::ByteStream,
        hashes: bool,
    ) -> Result<ReadBlob, ReadError> {
        let cap = self.bounds[i];
        match self.permits[i].take() {
            Some(permit) => {
                // small: capped at the bound, which is at most the spool threshold.
                let mut buf = bytes::BytesMut::with_capacity(cap as usize);
                while let Some(chunk) = stream.next().await {
                    let chunk = chunk.map_err(ReadError::Source)?;
                    if (buf.len() + chunk.len()) as u64 > cap {
                        return Err(ReadError::Overrun);
                    }
                    buf.extend_from_slice(&chunk);
                }
                let data = buf.freeze();
                let hashes = hashes.then(|| BodyHashes::of(&data, None));
                let data = self.limit.body(data).map_err(ReadError::Source)?;
                Ok(ReadBlob {
                    blob: HeldBlob::Memory {
                        data,
                        _permit: permit,
                    },
                    hashes,
                })
            }
            None => {
                let reservation = self
                    .reservation
                    .as_ref()
                    .expect("a body not in memory has a reservation");
                let file = reservation.file().map_err(ReadError::Spool)?;
                let need = if hashes {
                    Sha256Need::Compute
                } else {
                    Sha256Need::Skip
                };
                let fill = file
                    .fill_from_stream(&mut stream, cap, need)
                    .await
                    .map_err(|e| match e {
                        SpoolFillError::Source(e) => ReadError::Source(e),
                        SpoolFillError::Write(e) => ReadError::Spool(e),
                        SpoolFillError::Overrun { .. } => ReadError::Overrun,
                    })?;
                Ok(ReadBlob {
                    blob: HeldBlob::Spooled {
                        file,
                        len: fill.written,
                    },
                    hashes: hashes.then_some(fill.hashes),
                })
            }
        }
    }
}

impl<S: StorageBackend> DeltaGliderEngine<S> {
    /// Reserve, never waiting, the budget of bodies of at most `bounds`
    /// bytes, written to `dest_bucket`: memory for each body up to the
    /// spool threshold that the memory budget grants, one spool
    /// reservation for the others and their writes' temp files.
    pub(crate) async fn reserve_holds(
        &self,
        dest_bucket: &str,
        bounds: &[u64],
    ) -> Result<Holds, HoldError> {
        let threshold = self.spool_threshold();
        let permits: Vec<Option<MemoryPermit>> = bounds
            .iter()
            .map(|&b| {
                (b <= threshold)
                    .then(|| self.memory_budget().try_reserve(b))
                    .flatten()
            })
            .collect();
        let mut bodies = Vec::with_capacity(bounds.len());
        for (&bound, permit) in bounds.iter().zip(&permits) {
            let in_memory = permit.is_some();
            let write_extra = if in_memory {
                0
            } else {
                let object = crate::deltaglider::ingest::Destination::Object;
                self.storage_spool_extra(dest_bucket, object, bound).await
            };
            bodies.push(BodyPlan {
                bound,
                in_memory,
                write_extra,
            });
        }
        let plan = plan_spool(&bodies);
        let reservation = if plan == 0 {
            None
        } else {
            plan_fits(
                plan,
                self.spool.max_bytes(),
                self.spool.backend_share_bytes(),
            )
            .map_err(HoldError::NeverFits)?;
            let admission = self
                .admit_new_spool_write(crate::deltaglider::spool::HeldSpool::NOTHING)
                .map_err(HoldError::Refused)?;
            match self
                .reserve_ingest_spool(plan, admission, super::resources::SpoolWait::Now)
                .await
            {
                Ok(r) => Some(r),
                Err(_) => return Err(HoldError::Busy("the spool has no room now")),
            }
        };
        Ok(Holds {
            permits,
            bounds: bounds.to_vec(),
            reservation,
            limit: SmallLimit::new(threshold),
        })
    }

    /// [`Self::reserve_holds`] for a caller that holds no lock: a busy
    /// budget is tried again after a short sleep, then `Overloaded`
    /// ([`BUDGET_BUSY`]); a plan that never fits is `SpoolTooSmall`. In a
    /// commit scope (a lock is held) it tries once and never sleeps.
    pub(crate) async fn reserve_holds_with_backoff(
        &self,
        dest_bucket: &str,
        bounds: &[u64],
    ) -> Result<Holds, EngineError> {
        let mut backoff = Backoff::new();
        loop {
            match self.reserve_holds(dest_bucket, bounds).await {
                Ok(h) => return Ok(h),
                Err(HoldError::NeverFits(why)) => {
                    return Err(EngineError::SpoolTooSmall(format!(
                        "the object cannot be held: {why}"
                    )))
                }
                Err(HoldError::Refused(e)) => return Err(e),
                Err(HoldError::Busy(_)) => {}
            }
            if !backoff.wait().await {
                return Err(EngineError::Overloaded(BUDGET_BUSY.into()));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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

    /// A plan above the budget or above one backend's share never fits.
    #[test]
    fn a_plan_fits_the_budget_and_the_share() {
        const MIB: u64 = 1 << 20;
        assert!(plan_fits(16 * MIB, 16 * MIB, None).is_ok());
        assert!(plan_fits(16 * MIB + 1, 16 * MIB, None).is_err());
        assert!(plan_fits(8 * MIB, 16 * MIB, Some(8 * MIB)).is_ok());
        let share = plan_fits(8 * MIB + 1, 16 * MIB, Some(8 * MIB)).unwrap_err();
        assert!(share.contains("share"), "{share}");
    }
}
