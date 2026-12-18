// SPDX-License-Identifier: BUSL-1.1

//! THE adoption rule of a data directory: when the proxy writes the
//! [`ROOT_MARKER`] that every request checks (`fsio::root_live`). Engine
//! construction and the start-up/apply health probes both call
//! [`adopt_root`], so they never disagree.
//!
//! - Marker there: served.
//! - Served earlier in this process, marker gone: refused (a rebuild never
//!   adopts or creates it again).
//! - Root missing: created with its marker, but only by the first call for
//!   that path in this process; later (an apply, a re-probe) it stays down.
//! - Root holds entries: adopted (a data directory from an older release).
//! - Root empty and a mount point (its device differs from its parent's):
//!   adopted (a fresh volume).
//! - Root empty on its parent's device: refused. It is either a fresh
//!   directory or an unmounted volume, and only the operator knows which.
//!
//! A refused backend stays down until a rebuild (config apply) or restart
//! adopts its root and runs the full set-up.

use super::fsio::{self, ROOT_MARKER};
use crate::storage::StorageError;
use std::collections::HashSet;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

type PathSet = std::sync::LazyLock<parking_lot::Mutex<HashSet<PathBuf>>>;

/// The roots that an earlier call in this process saw.
static SEEN: PathSet = std::sync::LazyLock::new(Default::default);

/// The roots that this process served (adopted) at least once.
static SERVED: PathSet = std::sync::LazyLock::new(Default::default);

/// The roots whose last adoption was refused: down until one is adopted.
static REFUSED: PathSet = std::sync::LazyLock::new(Default::default);

/// The refused roots already logged, so a refusal logs one line.
static LOGGED: PathSet = std::sync::LazyLock::new(Default::default);

/// Why the adoption rule did not serve a root.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Refusal {
    /// Missing, and an earlier construction in this process saw it.
    Missing,
    NotADirectory,
    /// Served earlier in this process; its marker is gone.
    Lost,
    /// Empty, unmarked, on its parent's device.
    Empty,
}

impl Refusal {
    pub(super) fn error(self, root: &Path) -> StorageError {
        StorageError::Unavailable(self.reason(root))
    }

    fn reason(self, root: &Path) -> String {
        match self {
            Refusal::Missing => format!("the data directory '{}' is missing", root.display()),
            Refusal::NotADirectory => {
                format!("the data directory '{}' is not a directory", root.display())
            }
            Refusal::Lost => format!(
                "the data directory '{}' lost its {ROOT_MARKER} file after this process \
                 served it (an unmounted volume?)",
                root.display()
            ),
            Refusal::Empty => format!(
                "the data directory '{}' is empty and has no {ROOT_MARKER} file, on the same \
                 device as its parent: it is either new or an unmounted volume",
                root.display()
            ),
        }
    }
}

/// Apply the adoption rule to `root`. `Ok(Ok)`: the root holds its marker
/// now. `Ok(Err)`: it is not served. `Err`: an I/O failure.
pub(super) async fn adopt_root(root: &Path) -> Result<Result<(), Refusal>, StorageError> {
    let first = SEEN.lock().insert(root.to_path_buf());
    let served = SERVED.lock().contains(root);
    let path = root.to_path_buf();
    let adopted = tokio::task::spawn_blocking(move || adopt_blocking(&path, first, served))
        .await
        .map_err(|e| StorageError::Other(format!("data directory check: {e}")))??;
    match adopted {
        Ok(()) => {
            SERVED.lock().insert(root.to_path_buf());
            REFUSED.lock().remove(root);
            LOGGED.lock().remove(root);
        }
        Err(refusal) => {
            REFUSED.lock().insert(root.to_path_buf());
            if LOGGED.lock().insert(root.to_path_buf()) {
                tracing::error!(
                    "[storage] {}: the backend answers 503 until a config apply or a restart \
                     after the fix. If this is the data directory, create the empty file \
                     '{}'; if a volume belongs here, mount it.",
                    refusal.reason(root),
                    root.join(ROOT_MARKER).display()
                );
            }
        }
    }
    Ok(adopted)
}

fn adopt_blocking(
    root: &Path,
    first: bool,
    served: bool,
) -> Result<Result<(), Refusal>, StorageError> {
    if fsio::stat_blocking(&root.join(ROOT_MARKER))?.is_some() {
        return Ok(Ok(()));
    }
    if served {
        return Ok(Err(Refusal::Lost));
    }
    let Some(meta) = fsio::stat_blocking(root)? else {
        if !first {
            return Ok(Err(Refusal::Missing));
        }
        std::fs::create_dir_all(root).map_err(|e| {
            std::io::Error::new(
                e.kind(),
                format!("cannot create the data directory '{}': {e}", root.display()),
            )
        })?;
        return mark(root).map(Ok);
    };
    if !meta.is_dir() {
        return Ok(Err(Refusal::NotADirectory));
    }
    let holds_entries = std::fs::read_dir(root)?.next().is_some();
    let parent_dev = match parent_of(root) {
        Some(parent) => fsio::stat_blocking(parent)?.map(|p| p.dev()),
        None => None,
    };
    if adopts(holds_entries, meta.dev(), parent_dev) {
        return mark(root).map(Ok);
    }
    Ok(Err(Refusal::Empty))
}

/// The directory that holds `root`: `.` for a relative name of one part.
fn parent_of(root: &Path) -> Option<&Path> {
    match root.parent() {
        Some(parent) if parent.as_os_str().is_empty() => Some(Path::new(".")),
        parent => parent,
    }
}

/// The health probe: adoption before a backend goes live, the marker after.
/// A root that this process refused stays down until one is adopted.
pub async fn probe_root(root: &Path, adopt: bool) -> Result<(), String> {
    let checked = if adopt {
        adopt_root(root)
            .await
            .and_then(|adopted| adopted.map_err(|refusal| refusal.error(root)))
    } else if REFUSED.lock().contains(root) {
        Err(fsio::not_served(root))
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
        // Down until a rebuild: the marker alone does not skip the set-up.
        marked_root(dir.path());
        std::fs::create_dir(dir.path().join("b")).unwrap();
        let head = fs.head_bucket("b").await;
        assert!(
            matches!(head, Err(StorageError::Unavailable(_))),
            "{head:?}"
        );
        let probe = probe_root(dir.path(), false).await;
        assert!(probe.is_err(), "the running probe agrees: {probe:?}");
        let rebuilt = FilesystemBackend::new(dir.path().to_path_buf())
            .await
            .unwrap();
        assert!(rebuilt.head_bucket("b").await.unwrap());
        assert!(
            !rebuilt.case_insensitive,
            "the set-up probed this directory"
        );
        probe_root(dir.path(), false).await.unwrap();
    }

    /// B1: a rebuild (config apply) re-runs adoption. A root that this
    /// process served and whose marker is gone is down: it is neither
    /// adopted again (it holds a bucket) nor made again when it is missing.
    #[tokio::test]
    async fn a_rebuild_never_adopts_or_creates_a_root_that_it_served() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("data");
        let fs = FilesystemBackend::new(root.clone()).await.unwrap();
        fs.create_bucket("b").await.unwrap();
        std::fs::remove_file(root.join(ROOT_MARKER)).unwrap();
        let rebuilt = FilesystemBackend::new(root.clone()).await.unwrap();
        assert!(!root.join(ROOT_MARKER).exists(), "not adopted again");
        let head = rebuilt.head_bucket("b").await;
        assert!(
            matches!(head, Err(StorageError::Unavailable(_))),
            "{head:?}"
        );
        std::fs::remove_dir_all(&root).unwrap();
        let rebuilt = FilesystemBackend::new(root.clone()).await.unwrap();
        assert!(!root.exists(), "not made again");
        assert!(rebuilt.create_bucket("b").await.is_err());
        assert!(!root.exists(), "CreateBucket does not make the root");
    }

    #[test]
    fn the_parent_of_a_relative_root_is_the_working_directory() {
        assert_eq!(parent_of(Path::new("data")), Some(Path::new(".")));
        assert_eq!(parent_of(Path::new("/srv/data")), Some(Path::new("/srv")));
        assert_eq!(parent_of(Path::new("/")), None);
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
