// SPDX-License-Identifier: BUSL-1.1

//! [`MpuAbortGuard`]: THE drop guard of every multipart upload that the
//! proxy opens on a backend for its own writes (a streaming copy, an
//! UploadPartCopy copy).
//!
//! A backend keeps the parts of an unfinished upload (and bills for them)
//! until somebody aborts it. A future that is dropped (a timeout, a killed
//! run, a shutdown) never reaches its `Err` arm, so the abort cannot hang on
//! error handling. The guard is armed when the upload is created and
//! disarmed only after Complete returned `Ok`; every other exit, a drop
//! included, aborts the upload.

use aws_sdk_s3::error::SdkError;
use aws_sdk_s3::operation::create_multipart_upload::builders::CreateMultipartUploadFluentBuilder;
use aws_sdk_s3::operation::create_multipart_upload::{
    CreateMultipartUploadError, CreateMultipartUploadOutput,
};
use aws_sdk_s3::Client;
use std::future::Future;
use std::pin::Pin;

type AbortFuture = Pin<Box<dyn Future<Output = ()> + Send>>;

/// Runs a CreateMultipartUpload request to its answer on its own task, so a
/// caller that is cut while the request is in flight cannot lose the upload
/// id: the task arms a guard from the answer, and the guard aborts the
/// upload unless the caller took the answer. The caller arms its own guard
/// at once, with no `.await` in between (the source guard checks it).
pub async fn answered<T, E>(
    request: impl Future<Output = Result<T, E>> + Send + 'static,
    guard_of: impl FnOnce(&T) -> Option<MpuAbortGuard> + Send + 'static,
) -> Result<T, E>
where
    T: Send + 'static,
    E: Send + 'static,
{
    let task = tokio::spawn(async move {
        let answer = request.await?;
        let guard = guard_of(&answer);
        Ok((answer, guard))
    });
    match task.await {
        Ok(Ok((answer, guard))) => {
            if let Some(guard) = guard {
                guard.disarm();
            }
            Ok(answer)
        }
        Ok(Err(e)) => Err(e),
        Err(join) => match join.try_into_panic() {
            Ok(panic) => std::panic::resume_unwind(panic),
            Err(_) => panic!("the CreateMultipartUpload task was cancelled"),
        },
    }
}

/// [`answered`] for a CreateMultipartUpload request of the SDK `client`:
/// THE way to send one. The guard of the answer aborts through `client`.
/// The request is boxed at once: a debug build keeps an SDK future of
/// hundreds of KiB on the stack otherwise.
#[allow(clippy::result_large_err)]
pub async fn answered_create(
    client: Client,
    bucket: &str,
    key: &str,
    request: CreateMultipartUploadFluentBuilder,
) -> Result<CreateMultipartUploadOutput, SdkError<CreateMultipartUploadError>> {
    let (bucket, key) = (bucket.to_string(), key.to_string());
    answered(Box::pin(request.send()), move |out| {
        out.upload_id()
            .map(|id| MpuAbortGuard::new(abort_request(client, bucket, key, id.to_string())))
    })
    .await
}

/// The abort request of one upload: best effort, safe to repeat.
pub fn abort_request(
    client: Client,
    bucket: String,
    key: String,
    upload_id: String,
) -> impl Fn() -> AbortFuture + Send + Sync + 'static {
    move || {
        let (client, bucket, key, upload_id) = (
            client.clone(),
            bucket.clone(),
            key.clone(),
            upload_id.clone(),
        );
        Box::pin(async move {
            if let Err(e) = client
                .abort_multipart_upload()
                .bucket(&bucket)
                .key(&key)
                .upload_id(&upload_id)
                .send()
                .await
            {
                tracing::warn!(
                    "Failed to abort multipart upload {bucket}/{key} ({upload_id}): {}",
                    aws_sdk_s3::error::DisplayErrorContext(&e)
                );
            }
        })
    }
}

/// Aborts a multipart upload when dropped, unless [`Self::disarm`]ed.
#[must_use = "a guard that is dropped at once aborts the upload at once"]
pub struct MpuAbortGuard {
    /// Kept (not consumed) by [`Self::abort`] until its request ended, so
    /// a cut during that request leaves the guard armed.
    abort: Option<Box<dyn Fn() -> AbortFuture + Send + Sync>>,
}

impl MpuAbortGuard {
    /// Arm a guard. `abort` makes the best-effort abort request; it may run
    /// twice (an explicit abort that is cut, then the drop), and an abort
    /// of an upload that is gone is harmless.
    pub fn new<F, Fut>(abort: F) -> Self
    where
        F: Fn() -> Fut + Send + Sync + 'static,
        Fut: Future<Output = ()> + Send + 'static,
    {
        Self {
            abort: Some(Box::new(move || Box::pin(abort()))),
        }
    }

    /// Complete returned `Ok`: nothing is left to abort.
    pub fn disarm(mut self) {
        self.abort = None;
    }

    /// Abort now and wait for the request (the error path). The guard stays
    /// armed until the request ended: a future that is cut here still
    /// aborts the upload from the drop.
    pub async fn abort(mut self) {
        if let Some(abort) = self.abort.as_ref() {
            abort().await;
        }
        self.abort = None;
    }
}

impl Drop for MpuAbortGuard {
    fn drop(&mut self) {
        let Some(abort) = self.abort.take() else {
            return;
        };
        // Drop is sync: the abort request runs on its own task.
        match tokio::runtime::Handle::try_current() {
            Ok(runtime) => {
                runtime.spawn(abort());
            }
            Err(_) => tracing::warn!(
                "a multipart upload was dropped outside a runtime; its parts stay on the backend"
            ),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    fn counting() -> (Arc<AtomicUsize>, MpuAbortGuard) {
        let n = Arc::new(AtomicUsize::new(0));
        let n2 = n.clone();
        let guard = MpuAbortGuard::new(move || {
            let n2 = n2.clone();
            async move {
                n2.fetch_add(1, Ordering::SeqCst);
            }
        });
        (n, guard)
    }

    async fn settle() {
        for _ in 0..50 {
            tokio::task::yield_now().await;
        }
    }

    #[tokio::test]
    async fn drop_aborts_once() {
        let (n, guard) = counting();
        drop(guard);
        settle().await;
        assert_eq!(n.load(Ordering::SeqCst), 1);
    }

    /// A caller that is cut while the request is in flight: the answer
    /// arrives later and its upload is aborted. A caller that is not cut
    /// takes the answer and nothing is aborted.
    #[tokio::test]
    async fn an_answer_that_nobody_takes_is_aborted() {
        let n = Arc::new(AtomicUsize::new(0));
        let abort = |n: Arc<AtomicUsize>| {
            move |_: &u8| {
                Some(MpuAbortGuard::new(move || {
                    let n = n.clone();
                    async move {
                        n.fetch_add(1, Ordering::SeqCst);
                    }
                }))
            }
        };
        let slow = async {
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            Ok::<u8, ()>(7)
        };
        let cut = tokio::time::timeout(
            std::time::Duration::from_millis(20),
            answered(slow, abort(n.clone())),
        )
        .await;
        assert!(cut.is_err(), "the caller was cut");
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        assert_eq!(n.load(Ordering::SeqCst), 1, "the answer was aborted");

        let taken = answered(async { Ok::<u8, ()>(7) }, abort(n.clone())).await;
        assert_eq!(taken, Ok(7));
        settle().await;
        assert_eq!(n.load(Ordering::SeqCst), 1, "a taken answer is not aborted");
    }

    #[tokio::test]
    async fn disarm_aborts_nothing() {
        let (n, guard) = counting();
        guard.disarm();
        settle().await;
        assert_eq!(n.load(Ordering::SeqCst), 0);
    }

    /// A cut during the explicit abort request still aborts, from the drop.
    #[tokio::test]
    async fn an_abort_that_is_cut_leaves_the_guard_armed() {
        let n = Arc::new(AtomicUsize::new(0));
        let started = Arc::new(AtomicUsize::new(0));
        let (n2, started2) = (n.clone(), started.clone());
        let guard = MpuAbortGuard::new(move || {
            let (n2, started2) = (n2.clone(), started2.clone());
            async move {
                // The first request stalls (it is cut); the second finishes.
                if started2.fetch_add(1, Ordering::SeqCst) == 0 {
                    std::future::pending::<()>().await;
                }
                n2.fetch_add(1, Ordering::SeqCst);
            }
        });
        let cut = tokio::time::timeout(std::time::Duration::from_millis(50), guard.abort()).await;
        assert!(cut.is_err(), "the abort was cut");
        settle().await;
        assert_eq!(started.load(Ordering::SeqCst), 2, "the drop aborted again");
        assert_eq!(n.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn explicit_abort_runs_once_and_drop_adds_nothing() {
        let (n, guard) = counting();
        guard.abort().await;
        settle().await;
        assert_eq!(n.load(Ordering::SeqCst), 1);
    }

    /// The backends' own `create_multipart_upload` methods, which implement
    /// or forward the request: the caller above them holds the guard. An
    /// exemption is a (file, function) pair, never a function name alone.
    const TRAIT_METHODS: [(&str, &str); 4] = [
        // The client's CreateMultipartUpload: an in-memory relay upload, no
        // backend upload exists until the store at Complete.
        ("src/s3_adapter_s3s/mod.rs", "create_multipart_upload"),
        ("src/storage/s3/mod.rs", "create_multipart_upload"),
        ("src/storage/routing.rs", "create_multipart_upload"),
        ("src/storage/encrypting/mod.rs", "create_multipart_upload"),
    ];

    /// Openers that hand the guard to their caller (it is the caller that
    /// disarms or aborts it); every caller of one is checked too.
    const RETURNS_GUARD: [(&str, &str); 1] = [(
        "src/deltaglider/engine/store.rs",
        "begin_passthrough_multipart",
    )];

    type Files<'a> = [(&'a crate::source_scan::ast::Source, String)];

    /// The guard of a call: the first binding after the create call, in the
    /// same function, that IS `MpuAbortGuard::new(..)` (a wrapped guard,
    /// `foo(MpuAbortGuard::new(..))`, is not one).
    fn guard_after<'a>(
        src: &'a crate::source_scan::ast::Source,
        call: &crate::source_scan::ast::Call,
    ) -> Option<&'a crate::source_scan::ast::Binding> {
        src.prod
            .bindings
            .iter()
            .filter(|b| {
                b.func == call.func
                    && b.line >= call.line
                    && b.init_idents.iter().any(|i| i == "MpuAbortGuard")
                    && matches!(b.init_root.as_deref(), None | Some("new"))
            })
            .min_by_key(|b| b.line)
    }

    /// The upload id exists only after the create call returned, so the
    /// guard comes after it: the guard binding follows the create with no
    /// other `.await` between (the create's own is the only one), else a
    /// cut between them would leave the upload unguarded.
    fn awaits_between_create_and_guard(text: &str, create_line: usize, guard_line: usize) -> bool {
        let region: String = text
            .lines()
            .skip(create_line - 1)
            .take(guard_line.saturating_sub(create_line))
            .collect::<Vec<_>>()
            .join("\n");
        region.matches(".await").count() > 1
    }

    /// Is the guard ended in `func`: `disarm` or `abort` called ON that
    /// binding, or (for an opener that hands it to its caller) returned in
    /// a tuple?
    fn guard_is_ended(
        src: &crate::source_scan::ast::Source,
        func: usize,
        name: &str,
        returned: bool,
    ) -> bool {
        let on_binding = src.prod.calls.iter().any(|c| {
            c.func == func
                && c.method
                && (c.name == "disarm" || c.name == "abort")
                && c.root_ident.as_deref() == Some(name)
        });
        on_binding
            || (returned
                && src
                    .prod
                    .tuples
                    .iter()
                    .any(|t| t.elems.iter().any(|e| e == name)))
    }

    /// Is the guard of `func` leaked: `mem::forget(g)` or a `ManuallyDrop`?
    fn guard_is_leaked(src: &crate::source_scan::ast::Source, func: usize) -> bool {
        src.prod
            .calls
            .iter()
            .any(|c| c.func == func && c.named("forget"))
            || src
                .prod
                .paths
                .iter()
                .any(|p| p.func == func && p.segs.iter().any(|s| s == "ManuallyDrop"))
    }

    /// Functions that open a multipart upload on a backend without a guard:
    /// the guard is made right after the create (no other await between),
    /// bound as `MpuAbortGuard::new(..)`, ended by `disarm` or `abort` ON
    /// that binding (or returned by the opener, whose callers end it), and
    /// never leaked.
    fn unguarded(files: &Files<'_>) -> Vec<String> {
        let mut out = Vec::new();
        for (src, text) in files {
            for call in src.prod.calls_named("create_multipart_upload") {
                let name = src.fn_name(call.func);
                let answered = src
                    .prod
                    .calls
                    .iter()
                    .any(|c| c.func == call.func && c.name == "answered_create");
                let not_sdk = TRAIT_METHODS
                    .iter()
                    .chain(RETURNS_GUARD.iter())
                    .any(|(rel, f)| {
                        *rel == src.rel && *f == name && *rel != "src/storage/s3/mod.rs"
                    });
                if !answered && !not_sdk {
                    out.push(format!(
                        "{}:{} in {name}: the create request is not sent through answered_create",
                        src.rel, call.line
                    ));
                }
                if TRAIT_METHODS
                    .iter()
                    .any(|(rel, f)| *rel == src.rel && *f == name)
                {
                    continue;
                }
                let at = format!("{}:{} in {name}", src.rel, call.line);
                let Some(guard) = guard_after(src, call) else {
                    out.push(format!("{at}: no guard bound right after the create"));
                    continue;
                };
                if awaits_between_create_and_guard(text, call.line, guard.line) {
                    out.push(format!("{at}: an await between the create and the guard"));
                }
                let returned = RETURNS_GUARD
                    .iter()
                    .any(|(rel, f)| *rel == src.rel && *f == name);
                if !guard_is_ended(src, call.func, &guard.name, returned) {
                    out.push(format!("{at}: the guard is never disarmed or aborted"));
                }
                if guard_is_leaked(src, call.func) {
                    out.push(format!("{at}: the guard is leaked"));
                }
            }
            for (_, opener) in RETURNS_GUARD {
                for call in src.prod.calls_named(opener) {
                    if src.fn_name(call.func) == opener {
                        continue;
                    }
                    let ends = src.prod.calls.iter().any(|c| {
                        c.func == call.func && c.method && (c.name == "disarm" || c.name == "abort")
                    });
                    if !ends || guard_is_leaked(src, call.func) {
                        out.push(format!(
                            "{}:{} calls {opener} and never ends its guard (or leaks it)",
                            src.rel, call.line
                        ));
                    }
                }
            }
        }
        out
    }

    fn real_files() -> Vec<(&'static crate::source_scan::ast::Source, String)> {
        crate::source_scan::ast::src()
            .iter()
            .map(|src| {
                let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(&src.rel);
                (src, std::fs::read_to_string(path).unwrap_or_default())
            })
            .collect()
    }

    #[test]
    fn every_backend_multipart_upload_has_an_abort_guard() {
        let files = real_files();
        let found = unguarded(&files);
        assert!(found.is_empty(), "an upload without a guard: {found:?}");
        // The scan sees the openers and the caller it is about.
        for (rel, name) in [
            ("src/storage/s3/copy.rs", "copy_parts"),
            (
                "src/deltaglider/engine/store.rs",
                "begin_passthrough_multipart",
            ),
        ] {
            let (src, _) = files.iter().find(|(s, _)| s.rel == rel).unwrap();
            assert!(
                src.prod
                    .calls_named("create_multipart_upload")
                    .any(|c| src.fn_name(c.func) == name),
                "the scan missed {name} in {rel}"
            );
        }
        let (transfer, _) = files
            .iter()
            .find(|(s, _)| s.rel == "src/transfer.rs")
            .unwrap();
        assert!(
            transfer
                .prod
                .calls_named("begin_passthrough_multipart")
                .next()
                .is_some(),
            "the scan missed the caller of the opener"
        );

        // Fixtures: one good opener, and one bypass each.
        let text = r#"
async fn good(c: C) {
    let up = c.answered_create(c.create_multipart_upload().send()).await;
    let g = MpuAbortGuard::new(|| async {});
    g.disarm();
}
async fn bare(c: C) {
    let up = c.create_multipart_upload().send().await;
    let g = MpuAbortGuard::new(|| async {});
    g.disarm();
}
async fn bad(c: C) {
    c.create_multipart_upload().send().await;
}
async fn unbound(c: C) {
    c.create_multipart_upload().send().await;
    MpuAbortGuard::new(|| async {});
}
async fn never_ended(c: C) {
    c.create_multipart_upload().send().await;
    let g = MpuAbortGuard::new(|| async {});
}
async fn late(c: C) {
    c.create_multipart_upload().send().await;
    let x = c.other().await;
    let g = MpuAbortGuard::new(|| async {});
    g.disarm();
}
async fn forgotten(c: C) {
    c.create_multipart_upload().send().await;
    let g = MpuAbortGuard::new(|| async {});
    std::mem::forget(g);
}
async fn wrapped(c: C) {
    c.create_multipart_upload().send().await;
    let g = keep(MpuAbortGuard::new(|| async {}));
    g.disarm();
}
async fn wrong_receiver(c: C, other: O) {
    c.create_multipart_upload().send().await;
    let g = MpuAbortGuard::new(|| async {});
    other.abort();
}
async fn caller(e: E) {
    let (h, g) = e.begin_passthrough_multipart(l).await;
}
"#;
        let fixture = crate::source_scan::ast::parse("src/x.rs", text);
        let other = crate::source_scan::ast::parse(
            "src/y.rs",
            "async fn create_multipart_upload(c: C) { c.create_multipart_upload(); }",
        );
        let files = [(&fixture, text.to_string()), (&other, String::new())];
        let found = unguarded(&files);
        let report = found.join("\n");
        for expected in [
            "in bare: the create request is not sent through answered_create",
            "in bad:",
            "in unbound:",
            "in never_ended:",
            "in late: an await between",
            "in forgotten: the guard is leaked",
            "in wrapped:",
            "in wrong_receiver: the guard is never",
            "src/y.rs",
            "never ends its guard",
        ] {
            assert!(
                report.contains(expected),
                "{expected} not caught:\n{report}"
            );
        }
        assert!(
            !report.contains("in good"),
            "the good opener passes:\n{report}"
        );
    }
}
