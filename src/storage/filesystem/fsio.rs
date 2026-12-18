// SPDX-License-Identifier: BUSL-1.1

//! Every probe of the filesystem backend: stat, existence, read, open and
//! remove (review B11). One rule decides what an I/O error means: only "no
//! file at this path" ([`absent`]) is an absence. Any other error (EIO,
//! EACCES, ESTALE) is an error. Read as "absent", a failed stat let a PUT
//! write a new delta reference over the live one, a delete reclaim the
//! reference under live deltas, and a DELETE "succeed" without deleting.
//! `filesystem_backend_probes_only_through_fsio` keeps the backend here.

use super::super::io_to_storage_error;
use super::super::traits::{io_error_is_path_type_conflict, StorageError};
use std::io;
use std::path::Path;

/// THE rule: the error means that no file is at this path (ENOENT, or a
/// path component that is a file: ENOTDIR, EISDIR).
pub(super) fn absent(e: &io::Error) -> bool {
    e.kind() == io::ErrorKind::NotFound || io_error_is_path_type_conflict(e)
}

/// The data directory of a backend, and the backend that a missing one
/// reports to the health state (`coordination::health::note_unavailable`).
pub(crate) struct Root {
    path: std::path::PathBuf,
    health_key: Option<(String, String)>,
}

impl Root {
    pub(super) fn new(path: std::path::PathBuf) -> Self {
        Self {
            path,
            health_key: None,
        }
    }

    /// A root that adoption refused: every path of the backend lies below
    /// [`NOT_SERVED`], which the proxy never creates, so every request meets
    /// a missing root and answers 503 (R3-09) until a rebuild adopts it.
    pub(super) fn refused(path: &Path) -> Self {
        Self::new(path.join(NOT_SERVED))
    }

    /// `(backend name, definition fingerprint)` of the passive health signal.
    pub(super) fn report_as(&mut self, name: String, fingerprint: String) {
        self.health_key = Some((name, fingerprint));
    }
}

impl AsRef<Path> for Root {
    fn as_ref(&self) -> &Path {
        &self.path
    }
}

impl std::ops::Deref for Root {
    type Target = Path;
    fn deref(&self) -> &Path {
        &self.path
    }
}

/// THE verdict of a bucket directory that is not there: a missing bucket
/// while the backend's root exists, else the backend is down (R3-09). Every
/// `BucketNotFound` of this backend comes from here.
pub(super) async fn missing_bucket(root: &Root, bucket: &str) -> StorageError {
    match root_present(root).await {
        Ok(()) => StorageError::BucketNotFound(bucket.to_string()),
        Err(e) => e,
    }
}

/// [`missing_bucket`] for a blocking task.
pub(super) fn missing_bucket_blocking(bucket_dir: &Path, bucket: &str) -> StorageError {
    match bucket_dir.parent().map(root_live_blocking) {
        Some(Err(e)) => e,
        _ => StorageError::BucketNotFound(bucket.to_string()),
    }
}

/// The file that marks a directory as a backend's data directory. A root
/// without it is not served: an unmounted volume leaves an empty mount point.
pub(crate) const ROOT_MARKER: &str = ".dg-root";

/// The folder below a refused root that the backend reads instead of the
/// root; nothing creates it (a bucket name never starts with `.`).
const NOT_SERVED: &str = ".dg-not-served";

/// Why a root that this process refused answers 503.
pub(super) fn not_served(root: &Path) -> StorageError {
    StorageError::Unavailable(format!(
        "the data directory '{}' was refused when the backend started; it is served after \
         a config apply or a restart",
        root.display()
    ))
}

/// THE liveness rule of a data directory: its [`ROOT_MARKER`] is there.
pub(super) async fn root_live(root: &Path) -> Result<(), StorageError> {
    if exists(&root.join(ROOT_MARKER)).await? {
        return Ok(());
    }
    Err(root_down(root, dir_exists(root).await?))
}

/// [`root_live`] for a blocking task.
pub(super) fn root_live_blocking(root: &Path) -> Result<(), StorageError> {
    if stat_blocking(&root.join(ROOT_MARKER))?.is_some() {
        return Ok(());
    }
    Err(root_down(root, dir_exists_blocking(root)?))
}

/// THE start of every walk and listing: whether `dir` is there to walk. A
/// missing `dir` is an empty walk only while the backend's root is live
/// (R3-09); a dead root is `Unavailable`, never an empty answer.
pub(super) async fn walk_dir(root: &Root, dir: &Path) -> Result<bool, StorageError> {
    if dir_exists(dir).await? {
        return Ok(true);
    }
    root_present(root).await?;
    Ok(false)
}

/// `Unavailable` unless the backend's root directory is there. The one
/// root check of the backend: a missing root is reported to the health
/// state at once, so the backend is gated before the next health round.
pub(super) async fn root_present(root: &Root) -> Result<(), StorageError> {
    let Err(down) = root_live(root).await else {
        return Ok(());
    };
    if let Some((name, fp)) = &root.health_key {
        crate::coordination::health::note_unavailable(name, fp, &down.to_string());
    }
    Err(down)
}

/// Why `root` is not served: it is missing, or it has no [`ROOT_MARKER`].
pub(super) fn root_down(root: &Path, dir_is_there: bool) -> StorageError {
    if root.file_name() == Some(std::ffi::OsStr::new(NOT_SERVED)) {
        return not_served(root.parent().unwrap_or(root));
    }
    StorageError::Unavailable(if dir_is_there {
        format!(
            "the data directory '{}' has no {ROOT_MARKER} file (an unmounted volume?)",
            root.display()
        )
    } else {
        format!(
            "the data directory '{}' of the backend is missing",
            root.display()
        )
    })
}

/// The storage error for `e` on the object `what`: an absence is NotFound.
pub(super) fn storage_error(e: io::Error, what: impl FnOnce() -> String) -> StorageError {
    if absent(&e) {
        StorageError::NotFound(what())
    } else {
        io_to_storage_error(e)
    }
}

/// A test's injected fault on `path` (see `fault::fail_io`).
#[cfg(test)]
fn injected(path: &Path) -> Option<io::Error> {
    super::fault::io_fault(path)
}

#[cfg(not(test))]
#[inline(always)]
fn injected(_path: &Path) -> Option<io::Error> {
    None
}

/// Every path a test's backend stats, for the syscall-cost tests (filter
/// by your own temp dir: tests run in parallel).
#[cfg(test)]
pub(super) static STATS: parking_lot::Mutex<Vec<std::path::PathBuf>> =
    parking_lot::Mutex::new(Vec::new());

#[cfg(test)]
fn record_stat(path: &Path) {
    STATS.lock().push(path.to_path_buf());
}

#[cfg(not(test))]
#[inline(always)]
fn record_stat(_path: &Path) {}

/// The file's metadata; `None` when no file is there.
pub(super) async fn stat(path: &Path) -> Result<Option<std::fs::Metadata>, StorageError> {
    record_stat(path);
    let res = match injected(path) {
        Some(e) => Err(e),
        None => tokio::fs::metadata(path).await,
    };
    match res {
        Ok(m) => Ok(Some(m)),
        Err(e) if absent(&e) => Ok(None),
        Err(e) => Err(io_to_storage_error(e)),
    }
}

pub(super) async fn exists(path: &Path) -> Result<bool, StorageError> {
    Ok(stat(path).await?.is_some())
}

pub(super) async fn dir_exists(path: &Path) -> Result<bool, StorageError> {
    Ok(stat(path).await?.is_some_and(|m| m.is_dir()))
}

/// [`dir_exists`] for blocking code (inside `spawn_blocking`).
pub(super) fn dir_exists_blocking(path: &Path) -> Result<bool, StorageError> {
    record_stat(path);
    let res = match injected(path) {
        Some(e) => Err(e),
        None => std::fs::metadata(path),
    };
    match res {
        Ok(m) => Ok(m.is_dir()),
        Err(e) if absent(&e) => Ok(false),
        Err(e) => Err(io_to_storage_error(e)),
    }
}

/// [`stat`] for blocking code.
pub(super) fn stat_blocking(path: &Path) -> Result<Option<std::fs::Metadata>, StorageError> {
    record_stat(path);
    let res = match injected(path) {
        Some(e) => Err(e),
        None => std::fs::metadata(path),
    };
    match res {
        Ok(m) => Ok(Some(m)),
        Err(e) if absent(&e) => Ok(None),
        Err(e) => Err(io_to_storage_error(e)),
    }
}

/// What one read of an object file's metadata xattr found.
pub(super) enum StoredXattr {
    Value(Vec<u8>),
    /// The file is there without the xattr (ENODATA): an unmanaged file.
    Missing,
    /// No file at this path ([`absent`]): no stat needs to follow.
    NoFile,
}

/// The metadata xattr of `path`, one `getxattr` (blocking). It tells "no
/// file" from "a file without the xattr", so a missing object form costs
/// no stat (P7.3).
pub(super) fn metadata_xattr_blocking(path: &Path) -> Result<StoredXattr, StorageError> {
    let res = match injected(path) {
        Some(e) => Err(e),
        None => xattr::get(path, crate::storage::xattr_meta::XATTR_NAME),
    };
    match res {
        Ok(Some(v)) => Ok(StoredXattr::Value(v)),
        Ok(None) => Ok(StoredXattr::Missing),
        Err(e) if absent(&e) => Ok(StoredXattr::NoFile),
        Err(e) => Err(io_to_storage_error(e)),
    }
}

/// Open `path` for reading (blocking).
pub(super) fn open_blocking(path: &Path) -> io::Result<std::fs::File> {
    match injected(path) {
        Some(e) => Err(e),
        None => std::fs::File::open(path),
    }
}

/// The whole file: the backend's `get_object`, whose callers ask for a
/// whole object on purpose.
pub(super) async fn read(path: &Path) -> io::Result<Vec<u8>> {
    match injected(path) {
        Some(e) => Err(e),
        // small: the whole-object read API (`get_object`).
        None => tokio::fs::read(path).await,
    }
}

pub(super) async fn open(path: &Path) -> io::Result<tokio::fs::File> {
    match injected(path) {
        Some(e) => Err(e),
        None => tokio::fs::File::open(path).await,
    }
}

pub(super) async fn remove_file(path: &Path) -> io::Result<()> {
    match injected(path) {
        Some(e) => Err(e),
        None => tokio::fs::remove_file(path).await,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Review B11: the backend probes the disk only through this module,
    /// so no site reads an I/O error as an absence. A line that must
    /// touch the disk directly says why with `fsio-exempt`.
    #[test]
    fn filesystem_backend_probes_only_through_fsio() {
        const RAW: &[&str] = &[
            "try_exists(",
            "unwrap_or(false)",
            ".exists()",
            "_dir.is_dir()",
            "path.is_dir()",
            "if let Ok(md)",
            "fs::metadata(",
            "symlink_metadata(",
            "fs::remove_file(",
            "fs::read(",
            "File::open(",
        ];
        let test_module = regex_lite::Regex::new(r"\n#\[cfg\(test\)\]\nmod \w+ \{").unwrap();
        let mut offenders = Vec::new();
        for file in ["mod.rs", "write.rs"] {
            let path = format!("src/storage/filesystem/{file}");
            let src = std::fs::read_to_string(&path).unwrap();
            let body = test_module.split(&src).next().unwrap();
            let lines: Vec<&str> = body.lines().collect();
            for (n, line) in lines.iter().enumerate() {
                let exempt = line.contains("fsio-exempt")
                    || n.checked_sub(1)
                        .is_some_and(|p| lines[p].contains("fsio-exempt"));
                if exempt || line.trim_start().starts_with("//") {
                    continue;
                }
                for raw in RAW {
                    if line.contains(raw) {
                        offenders.push(format!("{path}:{}: {raw}", n + 1));
                    }
                }
            }
        }
        assert!(offenders.is_empty(), "probe through fsio: {offenders:#?}");
    }

    /// R3-09: a walk or listing that finds no directory answers empty only
    /// after [`walk_dir`] checked the root. A plain probe that returns `Ok`
    /// on a miss is a walk that skipped it (`walk-exempt` says why not).
    #[test]
    fn every_empty_walk_checks_the_root() {
        let test_module = regex_lite::Regex::new(r"\n#\[cfg\(test\)\]\nmod \w+ \{").unwrap();
        let probe = regex_lite::Regex::new(r"if !(super::)?fsio::(exists|dir_exists)\(").unwrap();
        let mut offenders = Vec::new();
        for entry in std::fs::read_dir("src/storage/filesystem").unwrap() {
            let path = entry.unwrap().path();
            let name = path.file_name().unwrap().to_string_lossy().to_string();
            if name == "fsio.rs" || name.ends_with("tests.rs") || !name.ends_with(".rs") {
                continue;
            }
            let src = std::fs::read_to_string(&path).unwrap();
            let lines: Vec<&str> = test_module.split(&src).next().unwrap().lines().collect();
            for (n, pair) in lines.windows(2).enumerate() {
                let exempt = n > 0 && lines[n - 1].contains("walk-exempt");
                if probe.is_match(pair[0])
                    && pair[1].trim_start().starts_with("return Ok(")
                    && !exempt
                {
                    offenders.push(format!("{}:{}", path.display(), n + 1));
                }
            }
        }
        assert!(
            offenders.is_empty(),
            "start the walk with fsio::walk_dir: {offenders:#?}"
        );
    }

    /// R3-09: a missing bucket directory is "no such bucket" only while the
    /// root exists, so only [`missing_bucket`] makes a `BucketNotFound`.
    #[test]
    fn only_fsio_says_a_bucket_is_missing() {
        let test_module = regex_lite::Regex::new(r"\n#\[cfg\(test\)\]\nmod \w+ \{").unwrap();
        let mut offenders = Vec::new();
        for entry in std::fs::read_dir("src/storage/filesystem").unwrap() {
            let path = entry.unwrap().path();
            let name = path.file_name().unwrap().to_string_lossy().to_string();
            if name == "fsio.rs" || name.ends_with("tests.rs") || !name.ends_with(".rs") {
                continue;
            }
            let src = std::fs::read_to_string(&path).unwrap();
            let body = test_module.split(&src).next().unwrap();
            for (n, line) in body.lines().enumerate() {
                if line.contains("BucketNotFound(") && !line.contains("BucketNotFound(_)") {
                    offenders.push(format!("{}:{}", path.display(), n + 1));
                }
            }
        }
        assert!(
            offenders.is_empty(),
            "use fsio::missing_bucket: {offenders:#?}"
        );
    }

    #[test]
    fn only_no_such_file_is_absent() {
        for errno in [libc::ENOENT, libc::ENOTDIR, libc::EISDIR] {
            assert!(absent(&io::Error::from_raw_os_error(errno)), "{errno}");
        }
        for errno in [
            libc::EIO,
            libc::EACCES,
            libc::ESTALE,
            libc::EPERM,
            libc::ENOSPC,
        ] {
            assert!(!absent(&io::Error::from_raw_os_error(errno)), "{errno}");
        }
    }

    #[tokio::test]
    async fn a_stat_error_is_an_error_and_a_missing_file_is_none() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("f");
        assert!(stat(&file).await.unwrap().is_none());
        assert!(!dir_exists_blocking(&file).unwrap());
        std::fs::write(&file, b"x").unwrap();
        assert!(exists(&file).await.unwrap());
        // A path under a file is no file.
        assert!(!exists(&file.join("below")).await.unwrap());
        let fault = super::super::fault::fail_io(&file, libc::EIO);
        assert!(exists(&file).await.is_err());
        assert!(dir_exists(&file).await.is_err());
        assert!(dir_exists_blocking(&file).is_err());
        assert_eq!(fault.fired(), 3);
        drop(fault);
        assert!(exists(&file).await.unwrap());
    }
}
