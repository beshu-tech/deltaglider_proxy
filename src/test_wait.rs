// SPDX-License-Identifier: BUSL-1.1

//! Wait for a state in a test. The limit only ends a wait for something that
//! never happens: a slow host passes it, a broken property does not.

use std::future::Future;
use std::time::Duration;

/// The limit of every wait here.
const LIMIT: Duration = Duration::from_secs(30);

/// Poll `ready` every 10 ms; true when it held within the limit.
pub(crate) async fn within(mut ready: impl FnMut() -> bool) -> bool {
    tokio::time::timeout(LIMIT, async {
        while !ready() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .is_ok()
}

/// [`within`], panicking with `never: {what}` when it did not.
pub(crate) async fn until(what: &str, ready: impl FnMut() -> bool) {
    assert!(within(ready).await, "never: {what}");
}

/// [`until`] for a condition that has to await.
pub(crate) async fn until_async<Fut: Future<Output = bool>>(
    what: &str,
    mut ready: impl FnMut() -> Fut,
) {
    let waited = tokio::time::timeout(LIMIT, async {
        while !ready().await {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await;
    assert!(waited.is_ok(), "never: {what}");
}

/// Poll `found` until it gives a value.
pub(crate) async fn some_async<T, Fut: Future<Output = Option<T>>>(
    what: &str,
    mut found: impl FnMut() -> Fut,
) -> T {
    let waited = tokio::time::timeout(LIMIT, async {
        loop {
            if let Some(value) = found().await {
                return value;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await;
    waited.unwrap_or_else(|_| panic!("never: {what}"))
}
