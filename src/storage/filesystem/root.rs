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
//! A refused backend serves as soon as its root holds the marker
//! (`served::Gate::served`).

use super::fsio::{self, ROOT_MARKER};
use crate::storage::StorageError;
use std::collections::HashMap;
use std::os::unix::fs::MetadataExt;
use std::path::{Component, Path, PathBuf};

/// What this process knows of a root it saw.
#[derive(Default)]
struct Seen {
    /// Served (adopted or set up) at least once.
    served: bool,
    /// Its refusal is logged; cleared when it is served.
    logged: bool,
    /// Why its last set-up failed; the running probe checks it again.
    set_up_failed: Option<String>,
}

/// Every root this process saw, by [`normal`] path. One lock: a call reads
/// and writes its entry in one hold.
static ROOTS: std::sync::LazyLock<parking_lot::Mutex<HashMap<PathBuf, Seen>>> =
    std::sync::LazyLock::new(Default::default);

/// The index of a root: absolute, with no `.` parts (`./data` == `data`).
fn normal(root: &Path) -> PathBuf {
    let absolute = std::path::absolute(root).unwrap_or_else(|_| root.to_path_buf());
    absolute
        .components()
        .filter(|c| !matches!(c, Component::CurDir))
        .collect()
}

/// Records the outcome of a set-up of `root` (`None`: it passed).
pub(super) fn note_set_up(root: &Path, failed: Option<String>) {
    ROOTS.lock().entry(normal(root)).or_default().set_up_failed = failed;
}

fn set_up_failed(root: &Path) -> bool {
    ROOTS
        .lock()
        .get(&normal(root))
        .is_some_and(|seen| seen.set_up_failed.is_some())
}

/// Why a root with its marker is not served: its set-up failed.
pub(super) fn set_up_refusal(root: &Path, e: &StorageError) -> StorageError {
    StorageError::Unavailable(format!(
        "the data directory '{}' holds its {ROOT_MARKER} file, but its set-up failed: {e}",
        root.display()
    ))
}

/// Records that `root` is served: a rebuild never adopts or creates it again.
pub(super) fn note_served(root: &Path) {
    let mut roots = ROOTS.lock();
    let seen = roots.entry(normal(root)).or_default();
    seen.served = true;
    seen.logged = false;
    tracing::info!(
        "[storage] the data directory '{}' holds its {ROOT_MARKER} file: the backend serves it",
        root.display()
    );
}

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
    let path = root.to_path_buf();
    tokio::task::spawn_blocking(move || {
        let mut roots = ROOTS.lock();
        let (first, seen) = match roots.entry(normal(&path)) {
            std::collections::hash_map::Entry::Occupied(e) => (false, e.into_mut()),
            std::collections::hash_map::Entry::Vacant(e) => (true, e.insert(Seen::default())),
        };
        let adopted = adopt_blocking(&path, first, seen.served)?;
        match adopted {
            Ok(()) => {
                seen.served = true;
                seen.logged = false;
            }
            Err(refusal) if !seen.logged => {
                seen.logged = true;
                tracing::error!(
                    "[storage] {}: the backend answers 503 until the file '{}' exists. If this \
                     is the data directory, create that empty file; if a volume belongs here, \
                     mount it.",
                    refusal.reason(&path),
                    path.join(ROOT_MARKER).display()
                );
            }
            Err(_) => {}
        }
        Ok(adopted)
    })
    .await
    .map_err(|e| StorageError::Other(format!("data directory check: {e}")))?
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

/// The health probe: adoption before a backend goes live, the marker after
/// (the backend serves exactly while it is there).
pub async fn probe_root(root: &Path, adopt: bool) -> Result<(), String> {
    let checked = if adopt {
        adopt_root(root)
            .await
            .and_then(|adopted| adopted.map_err(|refusal| refusal.error(root)))
    } else {
        running_check(root).await
    };
    checked.map_err(|e| match e {
        StorageError::Unavailable(why) => why,
        e => format!("{}: {e}", root.display()),
    })
}

/// The marker, and the xattr check again while the last set-up failed.
async fn running_check(root: &Path) -> Result<(), StorageError> {
    fsio::root_live(root).await?;
    if !set_up_failed(root) {
        return Ok(());
    }
    let checked = fsio::xattr_supported(root).await;
    note_set_up(root, checked.as_ref().err().map(ToString::to_string));
    checked.map_err(|e| set_up_refusal(root, &e))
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
#[cfg(any(test, feature = "test-support"))]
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
        // B3: the marker alone brings it up, with no restart and no apply.
        marked_root(dir.path());
        std::fs::create_dir(dir.path().join("b")).unwrap();
        probe_root(dir.path(), false).await.unwrap();
        assert!(fs.head_bucket("b").await.unwrap());
        assert!(
            !fs.served_now().case_insensitive(),
            "the set-up probed this directory"
        );
    }

    /// B3: a backend built while its marker was gone (a volume blip during
    /// an apply) serves again when the marker returns.
    #[tokio::test]
    async fn a_lost_backend_serves_again_when_its_marker_returns() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("data");
        let fs = FilesystemBackend::new(root.clone()).await.unwrap();
        fs.create_bucket("b").await.unwrap();
        std::fs::remove_file(root.join(ROOT_MARKER)).unwrap();
        let rebuilt = FilesystemBackend::new(root.clone()).await.unwrap();
        let head = rebuilt.head_bucket("b").await;
        assert!(
            matches!(head, Err(StorageError::Unavailable(_))),
            "{head:?}"
        );
        marked_root(&root);
        assert!(rebuilt.head_bucket("b").await.unwrap());
        rebuilt.put_directory_marker("b", "k/").await.unwrap();
    }

    /// A set-up that fails answers 503 with its reason, reported to health;
    /// the running probe shows it down until the check passes.
    #[tokio::test]
    async fn a_failed_set_up_is_unavailable_until_its_check_passes() {
        let dir = tempfile::tempdir().unwrap();
        let fs = FilesystemBackend::new(dir.path().to_path_buf())
            .await
            .unwrap();
        marked_root(dir.path());
        std::fs::create_dir(dir.path().join("b")).unwrap();
        let probe_file = dir.path().join(crate::storage::xattr_meta::XATTR_PROBE);
        let fault = crate::storage::fail_io(&probe_file, libc::EOPNOTSUPP);
        let head = fs.head_bucket("b").await;
        assert!(
            matches!(&head, Err(StorageError::Unavailable(why)) if why.contains("set-up failed")),
            "{head:?}"
        );
        let probe = probe_root(dir.path(), false).await;
        assert!(
            probe
                .as_ref()
                .is_err_and(|why| why.contains("set-up failed")),
            "{probe:?}"
        );
        drop(fault);
        probe_root(dir.path(), false).await.unwrap();
        assert!(fs.head_bucket("b").await.unwrap());
    }

    /// A file at a bucket's path is no bucket: CreateBucket fails; an
    /// existing bucket directory is created again with no error.
    #[tokio::test]
    async fn create_bucket_fails_over_a_file_and_passes_over_a_bucket() {
        let dir = data_dir();
        let fs = FilesystemBackend::new(dir.path().to_path_buf())
            .await
            .unwrap();
        std::fs::write(dir.path().join("file"), b"x").unwrap();
        assert!(fs.create_bucket("file").await.is_err());
        fs.create_bucket("b").await.unwrap();
        fs.create_bucket("b").await.unwrap();
    }

    /// B4: an adoption that refuses (a gate probe, a rejected apply) leaves
    /// the running backend and its health as the marker says.
    #[tokio::test]
    async fn a_refused_adoption_leaves_the_running_backend_alone() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("data");
        let fs = FilesystemBackend::new(root.clone()).await.unwrap();
        fs.create_bucket("b").await.unwrap();
        std::fs::remove_file(root.join(ROOT_MARKER)).unwrap();
        let gate = probe_root(&root, true).await;
        assert!(gate.is_err(), "the gate probe refuses: {gate:?}");
        marked_root(&root);
        probe_root(&root, false).await.unwrap();
        assert!(fs.head_bucket("b").await.unwrap());
    }

    /// `./data`, `data` and its absolute path are one root, so a root served
    /// under one spelling is never adopted or created under another.
    #[test]
    fn a_root_has_one_index_under_every_spelling() {
        let cwd = std::env::current_dir().unwrap();
        assert_eq!(normal(Path::new("./data")), normal(Path::new("data")));
        assert_eq!(normal(Path::new("data")), cwd.join("data"));
        assert_eq!(normal(Path::new("/srv/./data")), Path::new("/srv/data"));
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
