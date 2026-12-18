// SPDX-License-Identifier: BUSL-1.1

//! THE adoption rule of a data directory: when the proxy writes the
//! [`ROOT_MARKER`] that every request checks (`fsio::root_live`). Engine
//! construction and the start-up/apply health probes both call
//! [`adopt_root`], so they never disagree.
//!
//! - Marker there: served.
//! - Root missing: created with its marker, but only by the first call for
//!   that path in this process; later (an apply, a re-probe) it stays down.
//! - Root holds entries: adopted (a data directory from an older release).
//! - Root empty and a mount point (its device differs from its parent's):
//!   adopted (a fresh volume).
//! - Root empty on its parent's device: refused. It is either a fresh
//!   directory or an unmounted volume, and only the operator knows which.

use super::fsio::{self, ROOT_MARKER};
use crate::storage::StorageError;
use std::collections::HashSet;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

/// The roots that an earlier call in this process saw.
static SEEN: std::sync::LazyLock<parking_lot::Mutex<HashSet<PathBuf>>> =
    std::sync::LazyLock::new(Default::default);

/// The refused roots already logged, so a refusal logs one line.
static LOGGED: std::sync::LazyLock<parking_lot::Mutex<HashSet<PathBuf>>> =
    std::sync::LazyLock::new(Default::default);

/// Apply the adoption rule to `root`. `Ok`: the root holds its marker now.
/// `Unavailable`: it is not served (missing, or refused); any other error is
/// an I/O failure.
pub(super) async fn adopt_root(root: &Path) -> Result<(), StorageError> {
    let first = SEEN.lock().insert(root.to_path_buf());
    let path = root.to_path_buf();
    let adopted = tokio::task::spawn_blocking(move || adopt_blocking(&path, first))
        .await
        .map_err(|e| StorageError::Other(format!("data directory check: {e}")))?;
    if let Err(StorageError::Unavailable(why)) = &adopted {
        if LOGGED.lock().insert(root.to_path_buf()) {
            tracing::error!(
                "[storage] {why}: the backend answers 503. If this is the data directory, \
                 create the empty file '{}'; if a volume belongs here, mount it.",
                root.join(ROOT_MARKER).display()
            );
        }
    }
    adopted
}

fn adopt_blocking(root: &Path, first: bool) -> Result<(), StorageError> {
    if fsio::stat_blocking(&root.join(ROOT_MARKER))?.is_some() {
        return Ok(());
    }
    let Some(meta) = fsio::stat_blocking(root)? else {
        if !first {
            return Err(fsio::root_down(root, false));
        }
        std::fs::create_dir_all(root).map_err(|e| {
            std::io::Error::new(
                e.kind(),
                format!("cannot create the data directory '{}': {e}", root.display()),
            )
        })?;
        return mark(root);
    };
    if !meta.is_dir() {
        return Err(StorageError::Unavailable(format!(
            "the data directory '{}' is not a directory",
            root.display()
        )));
    }
    let holds_entries = std::fs::read_dir(root)?.next().is_some();
    let parent_dev = match root.parent() {
        Some(parent) => fsio::stat_blocking(parent)?.map(|p| p.dev()),
        None => None,
    };
    if adopts(holds_entries, meta.dev(), parent_dev) {
        return mark(root);
    }
    Err(StorageError::Unavailable(format!(
        "the data directory '{}' is empty and has no {ROOT_MARKER} file, on the same \
         device as its parent: it is either new or an unmounted volume",
        root.display()
    )))
}

/// The health probe: adoption before a backend goes live, the marker after.
pub async fn probe_root(root: &Path, adopt: bool) -> Result<(), String> {
    let checked = if adopt {
        adopt_root(root).await
    } else {
        fsio::root_live(root).await
    };
    checked.map_err(|e| match e {
        StorageError::Unavailable(why) => why,
        e => format!("{}: {e}", root.display()),
    })
}

/// Pure: an existing root with no marker is adopted when it holds entries or
/// is a mount point (no parent, or another device than its parent).
fn adopts(holds_entries: bool, root_dev: u64, parent_dev: Option<u64>) -> bool {
    holds_entries || parent_dev.is_none_or(|dev| dev != root_dev)
}

fn mark(root: &Path) -> Result<(), StorageError> {
    match std::fs::File::create_new(root.join(ROOT_MARKER)) {
        Ok(_) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Ok(()),
        Err(e) => Err(e.into()),
    }
}

/// Mark `dir` as a data directory, as an operator would (tests).
/// A temp dir that a filesystem backend serves: it holds the marker.
#[cfg(test)]
pub(crate) fn data_dir() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    marked_root(dir.path());
    dir
}

/// Test roots: writes the marker and returns the path.
#[cfg(test)]
pub(crate) fn marked_root(dir: &Path) -> std::path::PathBuf {
    std::fs::write(dir.join(ROOT_MARKER), b"").unwrap();
    dir.to_path_buf()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::{FilesystemBackend, StorageBackend};

    #[test]
    fn an_empty_root_is_adopted_only_as_a_mount_point() {
        assert!(adopts(true, 1, Some(1)), "data present");
        assert!(adopts(false, 2, Some(1)), "an empty mount point");
        assert!(adopts(false, 1, None), "the filesystem root");
        assert!(
            !adopts(false, 1, Some(1)),
            "an empty directory on its parent's device"
        );
    }

    #[tokio::test]
    async fn an_empty_directory_on_its_parents_device_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let fs = FilesystemBackend::new(dir.path().to_path_buf())
            .await
            .unwrap();
        assert!(!dir.path().join(ROOT_MARKER).exists(), "no marker written");
        let head = fs.head_bucket("b").await;
        assert!(
            matches!(head, Err(StorageError::Unavailable(_))),
            "{head:?}"
        );
        let made = fs.create_bucket("b").await;
        assert!(
            matches!(made, Err(StorageError::Unavailable(_))),
            "{made:?}"
        );
        marked_root(dir.path());
        assert!(!fs.head_bucket("b").await.unwrap(), "served once marked");
    }

    #[tokio::test]
    async fn a_data_directory_without_a_marker_is_adopted() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("releases")).unwrap();
        let fs = FilesystemBackend::new(dir.path().to_path_buf())
            .await
            .unwrap();
        assert!(dir.path().join(ROOT_MARKER).exists());
        assert!(fs.head_bucket("releases").await.unwrap());
    }

    #[tokio::test]
    async fn a_missing_root_is_created_only_by_the_first_construction() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("data");
        let fs = FilesystemBackend::new(root.clone()).await.unwrap();
        assert!(root.join(ROOT_MARKER).exists());
        assert!(!fs.head_bucket("b").await.unwrap());
        std::fs::remove_dir_all(&root).unwrap();
        let again = FilesystemBackend::new(root.clone()).await.unwrap();
        assert!(!root.exists(), "a root that went away is not made again");
        let head = again.head_bucket("b").await;
        assert!(
            matches!(head, Err(StorageError::Unavailable(_))),
            "{head:?}"
        );
    }

    #[tokio::test]
    async fn a_removed_marker_takes_the_backend_down() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("data");
        let fs = FilesystemBackend::new(root.clone()).await.unwrap();
        fs.create_bucket("b").await.unwrap();
        std::fs::remove_file(root.join(ROOT_MARKER)).unwrap();
        let down = fs.confirm_reachable("b").await;
        assert!(
            matches!(down, Err(StorageError::Unavailable(_))),
            "{down:?}"
        );
        marked_root(&root);
        fs.confirm_reachable("b").await.unwrap();
    }
}
