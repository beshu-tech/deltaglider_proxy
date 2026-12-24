// SPDX-License-Identifier: BUSL-1.1

//! Peak heap of the server-side copy paths. One process, one case at a
//! time, a counting global allocator: each case must stay within a fixed
//! bound that does not grow with the object (64 MiB objects, 1 MiB spool
//! threshold).

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering};

struct Counting;

static CURRENT: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let p = System.alloc(layout);
        if !p.is_null() {
            let now = CURRENT.fetch_add(layout.size(), Ordering::Relaxed) + layout.size();
            PEAK.fetch_max(now, Ordering::Relaxed);
        }
        p
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        System.dealloc(ptr, layout);
        CURRENT.fetch_sub(layout.size(), Ordering::Relaxed);
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        let p = System.realloc(ptr, layout, new_size);
        if !p.is_null() {
            if new_size > layout.size() {
                let grow = new_size - layout.size();
                let now = CURRENT.fetch_add(grow, Ordering::Relaxed) + grow;
                PEAK.fetch_max(now, Ordering::Relaxed);
            } else {
                CURRENT.fetch_sub(layout.size() - new_size, Ordering::Relaxed);
            }
        }
        p
    }
}

#[global_allocator]
static ALLOC: Counting = Counting;

const MIB: usize = 1024 * 1024;
const THRESHOLD: u64 = MIB as u64;
const OBJECT: usize = 16 * MIB;
/// The most a case may grow the heap: bodies up to the threshold, their
/// seal, stream buffers. A whole-blob path grows by one to three objects.
const BOUND: usize = 8 * MIB;

/// Heap growth above the level at the start of `f`.
async fn peak_growth<F: std::future::Future<Output = T>, T>(f: F) -> (T, usize) {
    let base = CURRENT.load(Ordering::Relaxed);
    PEAK.store(base, Ordering::Relaxed);
    let out = f.await;
    (out, PEAK.load(Ordering::Relaxed).saturating_sub(base))
}

/// Deterministic bytes: `seed` picks the version.
fn bytes(seed: u64, len: usize) -> Vec<u8> {
    let mut x = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
    (0..len)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x as u8
        })
        .collect()
}

/// `base` with every other 64 KiB block of the first 70% replaced: a delta
/// of about a third of the object, below the default delta ratio.
fn variant(base: &[u8], seed: u64) -> Vec<u8> {
    let mut out = base.to_vec();
    let noise = bytes(seed, base.len());
    let block = 64 * 1024;
    let mut at = 0;
    while at + block <= base.len() * 7 / 10 {
        out[at..at + block].copy_from_slice(&noise[at..at + block]);
        at += 2 * block;
    }
    out
}

struct Report {
    name: &'static str,
    growth: usize,
    note: String,
}

async fn run() -> Vec<Report> {
    let mut reports = Vec::new();
    let base = bytes(1, OBJECT);
    let second = variant(&base, 2);

    // Background copy whose destination folder has no reference: the
    // fast path seeds it, then ships the delta.
    {
        let rig = deltaglider_proxy::test_support::encrypted_rig(THRESHOLD).await;
        rig.put("src", "a/v1.bin", &base).await;
        let ((), growth) = peak_growth(async {
            let strategy = rig.copy(("src", "a/v1.bin"), ("dst", "a/v1.bin")).await;
            assert_eq!(strategy, "DeltaPassthrough", "seed case took {strategy}");
        })
        .await;
        assert!(rig.get("dst", "a/v1.bin").await == base, "seed copy bytes");
        reports.push(Report {
            name: "background copy, seed",
            growth,
            note: String::new(),
        });
    }

    // Background copy of a large delta into a folder that holds the same
    // reference: the fast path ships the delta only.
    {
        let rig = deltaglider_proxy::test_support::encrypted_rig(THRESHOLD).await;
        rig.put("src", "b/v1.bin", &base).await;
        let label = rig.put("src", "b/v2.bin", &second).await;
        assert_eq!(label, "delta", "fixture: v2 must be a delta");
        rig.copy(("src", "b/v1.bin"), ("dst", "b/v1.bin")).await;
        let ((), growth) = peak_growth(async {
            let strategy = rig.copy(("src", "b/v2.bin"), ("dst", "b/v2.bin")).await;
            assert_eq!(strategy, "DeltaPassthrough", "ship case took {strategy}");
        })
        .await;
        assert!(
            rig.get("dst", "b/v2.bin").await == second,
            "ship copy bytes"
        );
        reports.push(Report {
            name: "background copy, ship",
            growth,
            note: String::new(),
        });
    }

    // Client CopyObject of a delta source into a folder with no reference.
    {
        let rig = deltaglider_proxy::test_support::encrypted_rig(THRESHOLD).await;
        rig.put("src", "c/v1.bin", &base).await;
        let (shipped, growth) =
            peak_growth(rig.client_copy(("src", "c/v1.bin"), ("dst", "c/v1.bin"))).await;
        assert!(shipped, "client copy fell back");
        assert!(
            rig.get("dst", "c/v1.bin").await == base,
            "client copy bytes"
        );
        reports.push(Report {
            name: "client CopyObject, seed",
            growth,
            note: String::new(),
        });
    }

    // Heal re-stamp of a large stored delta.
    {
        let rig = deltaglider_proxy::test_support::encrypted_rig(THRESHOLD).await;
        rig.put("dst", "d/v1.bin", &base).await;
        rig.put("dst", "d/v2.bin", &second).await;
        let before = rig.version("dst", "d/v2.bin").await;
        let ((), growth) = peak_growth(rig.heal("dst", "d/v2.bin")).await;
        assert_ne!(
            rig.version("dst", "d/v2.bin").await,
            before,
            "heal wrote nothing"
        );
        assert!(rig.get("dst", "d/v2.bin").await == second, "heal bytes");
        reports.push(Report {
            name: "heal re-stamp",
            growth,
            note: String::new(),
        });
    }

    // Re-encrypt rewrites of a large reference and a large delta.
    {
        let rig = deltaglider_proxy::test_support::encrypted_rig(THRESHOLD).await;
        rig.put("dst", "e/v1.bin", &base).await;
        let label = rig.put("dst", "e/v2.bin", &second).await;
        assert_eq!(label, "delta", "fixture: v2 must be a delta");
        let (bytes, growth) = peak_growth(rig.rewrite_reference("dst", "e")).await;
        assert_eq!(bytes, OBJECT as u64, "reference rewrite size");
        reports.push(Report {
            name: "re-encrypt reference rewrite",
            growth,
            note: String::new(),
        });
        let (bytes, growth) = peak_growth(rig.rewrite_delta("dst", "e/v2.bin")).await;
        assert!(
            bytes > THRESHOLD,
            "fixture: the delta must spool ({bytes} B)"
        );
        assert!(rig.get("dst", "e/v2.bin").await == second, "rewrite bytes");
        reports.push(Report {
            name: "re-encrypt delta rewrite",
            growth,
            note: format!("delta {:.1} MiB", bytes as f64 / MIB as f64),
        });
    }
    reports
}

fn main() {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("runtime");
    let reports = runtime.block_on(run());
    let mut failed = 0;
    for r in &reports {
        let ok = r.growth <= BOUND;
        if !ok {
            failed += 1;
        }
        println!(
            "{} {:<28} peak heap growth {:>6.1} MiB (bound {} MiB) {}",
            if ok { "ok  " } else { "FAIL" },
            r.name,
            r.growth as f64 / MIB as f64,
            BOUND / MIB,
            r.note
        );
    }
    println!(
        "memory_bound: {} passed, {} failed",
        reports.len() - failed,
        failed
    );
    if failed > 0 {
        std::process::exit(1);
    }
}
