// SPDX-License-Identifier: BUSL-1.1

//! Atomic, durable file writes: the temp file in the target directory
//! (re-created if a prune removed it), `durable_rename` (file fsync,
//! rename, directory fsync) and the deferred-fsync pending set.

use super::*;

/// Temp file for an atomic write in `dir`, named so listings and bucket
/// deletion recognise it (`is_internal_temp_name`).
pub(super) fn internal_temp_in(dir: &Path) -> std::io::Result<NamedTempFile> {
    tempfile::Builder::new()
        .prefix(INTERNAL_TEMP_PREFIX)
        .tempfile_in(dir)
}

/// Every directory `mkdir_within` asks for, for the syscall-cost tests.
#[cfg(test)]
pub(super) static MKDIRS: parking_lot::Mutex<Vec<PathBuf>> = parking_lot::Mutex::new(Vec::new());

/// How often a write re-creates a directory that a concurrent DELETE pruned.
pub(super) const MKDIR_ATTEMPTS: usize = 8;

/// Create `dir` and its missing ancestors inside `bucket_dir`, never the
/// bucket dir itself (a deleted bucket stays deleted: C-P0-1). A DELETE of
/// another key prunes empty ancestors under its own locks, so a
/// component can vanish mid-walk: the walk starts again while the bucket
/// exists (storage-1). Blocking.
pub(super) fn mkdir_within(
    bucket: &str,
    bucket_dir: &Path,
    dir: &Path,
) -> Result<(), StorageError> {
    let Ok(rel) = dir.strip_prefix(bucket_dir) else {
        return Err(StorageError::Other(format!(
            "ensure_dir called with path {:?} outside bucket {}",
            dir, bucket
        )));
    };
    'walk: for _ in 0..MKDIR_ATTEMPTS {
        let mut current = bucket_dir.to_path_buf();
        for component in rel.components() {
            current.push(component);
            #[cfg(test)]
            MKDIRS.lock().push(current.clone());
            match std::fs::create_dir(&current) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    if !super::fsio::dir_exists_blocking(bucket_dir)? {
                        return Err(super::fsio::missing_bucket_blocking(bucket_dir, bucket));
                    }
                    continue 'walk;
                }
                Err(e) => return Err(StorageError::from(e)),
            }
        }
        return Ok(());
    }
    Err(StorageError::Throttled(format!(
        "directory {dir:?} was removed {MKDIR_ATTEMPTS} times while it was created"
    )))
}

/// The directories that this process made or found while writing, so a
/// write into a known folder asks for none (P7.3). Process-wide, like the
/// pending-fsync set: paths are absolute, and an engine rebuild replaces
/// the backend, not the disk. Bounded: a full set starts over.
///
/// A stale entry is never wrong, only slower: a DELETE's prune, a bucket
/// delete, or a hand removal can take a known folder away, and the write's
/// temp file then gets ENOENT and makes the folder again
/// ([`WriteDir::temp`]). The removers still forget what they remove.
static KNOWN_DIRS: std::sync::LazyLock<parking_lot::Mutex<std::collections::HashSet<PathBuf>>> =
    std::sync::LazyLock::new(Default::default);

const KNOWN_DIRS_MAX: usize = 4096;

fn dir_is_known(dir: &Path) -> bool {
    KNOWN_DIRS.lock().contains(dir)
}

fn remember_dir(dir: &Path) {
    let mut known = KNOWN_DIRS.lock();
    if known.len() >= KNOWN_DIRS_MAX {
        known.clear();
    }
    known.insert(dir.to_path_buf());
}

/// Forget `root` and every known directory below it (a prune, a bucket
/// delete).
pub(super) fn forget_dirs_under(root: &Path) {
    KNOWN_DIRS.lock().retain(|d| !d.starts_with(root));
}

/// The directory an atomic write puts its temp file in. Made only by
/// `FilesystemBackend::ensure_dir`, so every write can re-create it.
#[derive(Debug)]
pub(super) struct WriteDir {
    pub(super) bucket: String,
    pub(super) bucket_dir: PathBuf,
    pub(super) dir: PathBuf,
}

impl WriteDir {
    /// A temp file in the directory. A DELETE of another key, in this
    /// deltaspace or another, can prune the directory between `ensure_dir`
    /// and here: a passthrough write holds its key's lock only (P7.4).
    /// The PUT then got ENOENT, which reads as 404 NoSuchKey: create the
    /// directory again and retry.
    /// Once the temp file exists, the directory is not empty, so the
    /// rename that follows cannot lose it. Blocking.
    ///
    /// The directory is made first unless this process knows it already.
    pub(super) fn temp(&self) -> Result<NamedTempFile, StorageError> {
        if !dir_is_known(&self.dir) {
            mkdir_within(&self.bucket, &self.bucket_dir, &self.dir)?;
            remember_dir(&self.dir);
        }
        for _ in 0..MKDIR_ATTEMPTS {
            match internal_temp_in(&self.dir) {
                Ok(tmp) => return Ok(tmp),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    mkdir_within(&self.bucket, &self.bucket_dir, &self.dir)?;
                }
                Err(e) => return Err(io_to_storage_error(e)),
            }
        }
        internal_temp_in(&self.dir).map_err(io_to_storage_error)
    }
}

/// Whether a write fsyncs its file before the rename (the default) or
/// leaves that to [`StorageBackend::flush_pending`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Durability {
    Sync,
    Deferred,
}

impl Durability {
    /// An object (delta / passthrough) write: deferred only inside
    /// [`crate::storage::with_deferred_fsync`]. Reference writes and directory
    /// markers use `Durability::Sync` directly.
    pub(super) fn for_object() -> Self {
        if crate::storage::fsync_deferred() {
            Durability::Deferred
        } else {
            Durability::Sync
        }
    }
}

/// Deferred writes not yet made durable. Process-wide, not per backend: an
/// engine rebuild (config apply) replaces the backend between a write and
/// its flush, and the flush must still cover the write. Bounded: a write
/// that fills it flushes it.
pub(super) static PENDING_FSYNC: parking_lot::Mutex<Vec<PathBuf>> =
    parking_lot::Mutex::new(Vec::new());

pub(super) const PENDING_FSYNC_MAX: usize = 256;

/// fsync every file in `paths`, up to `FSYNC_PARALLEL` at a time: fsyncs
/// that run together share one journal commit (ext4, XFS), which makes a
/// flush of 20 files about 6x cheaper than 20 fsyncs in a row. A file that
/// is gone (deleted, or replaced by a later write, which fsyncs or defers
/// on its own) is skipped. The paths that fail go back to the pending set.
pub(super) fn fsync_paths(paths: Vec<PathBuf>) -> Result<(), StorageError> {
    const FSYNC_PARALLEL: usize = 32;
    let mut first_err = None;
    for batch in paths.chunks(FSYNC_PARALLEL) {
        let results: Vec<std::io::Result<()>> = std::thread::scope(|s| {
            let handles: Vec<_> = batch
                .iter()
                .map(|path| {
                    s.spawn(move || match sync_path(path) {
                        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
                        other => other,
                    })
                })
                .collect();
            handles
                .into_iter()
                .map(|h| {
                    h.join()
                        .unwrap_or_else(|_| Err(std::io::Error::other("fsync thread panicked")))
                })
                .collect()
        });
        for (path, res) in batch.iter().zip(results) {
            if let Err(e) = res {
                PENDING_FSYNC.lock().push(path.clone());
                first_err.get_or_insert(e);
            }
        }
    }
    match first_err {
        Some(e) => Err(io_to_storage_error(e)),
        None => Ok(()),
    }
}

/// Paths that `sync_path` made durable, for the tests.
#[cfg(test)]
pub(super) static SYNCED: parking_lot::Mutex<Vec<PathBuf>> = parking_lot::Mutex::new(Vec::new());

/// fsync a file or a directory. A directory fsync makes its entries
/// durable: without it, a rename can be lost on power loss (ext4, XFS)
/// although the file's own data is on disk.
pub(super) fn sync_path(path: &Path) -> std::io::Result<()> {
    std::fs::File::open(path)?.sync_all()?; // fsio-exempt: errors propagate
    #[cfg(test)]
    SYNCED.lock().push(path.to_path_buf());
    Ok(())
}

/// Make the pending deferred writes durable (blocking).
pub(super) fn flush_pending_fsync() -> Result<(), StorageError> {
    let paths = std::mem::take(&mut *PENDING_FSYNC.lock());
    fsync_paths(paths)
}

/// The async side of a detached blocking write's commit. A blocking task
/// keeps running when its caller's future is dropped (a cancelled request),
/// and its rename then landed after the caller had released its locks: a
/// late reference.bin rename replaced the baseline of a PUT that ran in
/// between (B021). Dropping the gate before the commit cancels the rename;
/// a rename in progress finishes before the drop returns, so once the
/// caller's later locals (its locks) are released, no rename can land.
pub(super) struct CommitGate(std::sync::Arc<parking_lot::Mutex<bool>>);

/// The blocking side of a [`CommitGate`]: [`durable_rename`] commits
/// through it.
pub(super) struct CommitTicket(std::sync::Arc<parking_lot::Mutex<bool>>);

/// A gate for one write: keep the gate in the async function across the
/// `await` of the blocking task, move the ticket into the task.
pub(super) fn commit_gate() -> (CommitGate, CommitTicket) {
    let cancelled = std::sync::Arc::new(parking_lot::Mutex::new(false));
    (CommitGate(cancelled.clone()), CommitTicket(cancelled))
}

impl Drop for CommitGate {
    fn drop(&mut self) {
        *self.0.lock() = true;
    }
}

/// The end of every atomic write, and the one owner of its durability:
/// fsync the file, rename it over `target`, fsync the parent directory
/// (the rename is an entry of it); or, `Deferred`, rename and record the
/// file and its directory in the pending set for `flush_pending`.
/// Blocking.
pub(super) fn durable_rename(
    tmp: NamedTempFile,
    target: &Path,
    durability: Durability,
    ticket: CommitTicket,
) -> Result<(), StorageError> {
    if durability == Durability::Sync {
        tmp.as_file().sync_all().map_err(io_to_storage_error)?;
    }
    {
        // Held across the rename only: a cancelling drop waits for it.
        let cancelled = ticket.0.lock();
        if *cancelled {
            // `tmp` is dropped (and removed) with this return.
            return Err(StorageError::Other(
                "write cancelled before its commit".to_string(),
            ));
        }
        tmp.persist(target)
            .map_err(|e| io_to_storage_error(e.error))?;
    }
    // The rename is an entry of the parent directory: durable only once
    // the directory is fsynced too (storage-5).
    let parent = target.parent().map(Path::to_path_buf);
    if durability == Durability::Sync {
        if let Some(dir) = &parent {
            sync_path(dir).map_err(io_to_storage_error)?;
        }
    }
    if durability == Durability::Deferred {
        let full = {
            let mut pending = PENDING_FSYNC.lock();
            pending.push(target.to_path_buf());
            // Many copies share one directory: fsync it once per flush.
            if let Some(dir) = parent {
                if !pending.contains(&dir) {
                    pending.push(dir);
                }
            }
            pending.len() >= PENDING_FSYNC_MAX
        };
        if full {
            flush_pending_fsync()?;
        }
    }
    Ok(())
}

/// Atomically write data + metadata to a file using write-to-temp + xattr + fsync + rename.
///
/// The xattr is written to the temp file BEFORE the rename, so a crash can never
/// leave a data file without its metadata. Either both are visible or neither is.
///
/// One blocking task does it all (directory, temp file, body, xattr,
/// rename): the body is a shared `Bytes`, so the task owns it without a
/// copy (storage-15: a copy of the whole body doubled the RAM of every
/// buffered write).
pub(super) async fn atomic_write_with_metadata(
    dir: WriteDir,
    path: &Path,
    data: Bytes,
    metadata: Option<&FileMetadata>,
    durability: Durability,
) -> Result<(), StorageError> {
    let path = path.to_path_buf();
    let meta_json = metadata.map(serde_json::to_vec).transpose()?;
    let (_gate, ticket) = commit_gate();
    tokio::task::spawn_blocking(move || {
        let mut tmp = dir.temp()?;
        tmp.write_all(&data).map_err(io_to_storage_error)?;
        // Write xattr to temp file BEFORE rename — atomic metadata+data visibility.
        if let Some(json) = &meta_json {
            xattr_meta::set_metadata_xattr(tmp.path(), json)?;
        }
        durable_rename(tmp, &path, durability, ticket)
    })
    .await
    .map_err(crate::storage::join_error)?
}

/// Materialise `src` at `dest` cheaply: hardlink (O(1), no extra bytes) when on
/// the same filesystem, byte-copy as fallback across fs boundaries (EXDEV).
/// `dest` is removed first (hard_link refuses an existing target — the caller may
/// hand a pre-created spool temp). READ side only (`get_reference_to_file`):
/// the spool gets a snapshot inode that a later reference rename never
/// touches. Never use it to WRITE a stored object — see
/// `put_reference_from_file`.
pub(super) async fn hardlink_or_copy(src: &Path, dest: &Path) -> Result<(), StorageError> {
    let _ = super::fsio::remove_file(dest).await;
    if fs::hard_link(src, dest).await.is_err() {
        fs::copy(src, dest).await?;
    }
    Ok(())
}

/// Atomically copy file data + metadata to destination using temp + rename.
pub(super) async fn atomic_copy_with_metadata(
    dir: WriteDir,
    source_path: &Path,
    target_path: &Path,
    metadata: &FileMetadata,
    durability: Durability,
) -> Result<(), StorageError> {
    let source = source_path.to_path_buf();
    let target = target_path.to_path_buf();
    let meta_json = serde_json::to_vec(metadata)?;

    let (_gate, ticket) = commit_gate();
    tokio::task::spawn_blocking(move || {
        // fsio-exempt: a write source, not a probe of the store.
        let mut src = std::fs::File::open(&source).map_err(io_to_storage_error)?;
        let mut tmp = dir.temp()?;
        std::io::copy(&mut src, &mut tmp).map_err(io_to_storage_error)?;
        xattr_meta::set_metadata_xattr(tmp.path(), &meta_json)?;
        durable_rename(tmp, &target, durability, ticket)
    })
    .await
    .map_err(crate::storage::join_error)?
}

/// What a server-side copy of a stored file found at its source.
pub(super) enum FileCopy {
    Copied,
    /// The source has no DG metadata xattr (an unmanaged file): nothing to
    /// pin the copy on, so the caller copies through the proxy.
    NoMetadata,
}

/// Copy the stored file `source_path` to `target_path` inside the
/// filesystem (`copy_file_range`, which the kernel can turn into a
/// reflink; a read/write loop across filesystems), with `metadata` as the
/// target's xattr, through a temp file and an atomic rename. The source's
/// xattr is read from the OPEN file, so it describes the copied bytes:
/// another generation than `pin` is `PreconditionFailed`.
pub(super) async fn atomic_server_copy(
    dir: WriteDir,
    source_path: &Path,
    target_path: &Path,
    pin: &FileMetadata,
    metadata: &FileMetadata,
    durability: Durability,
) -> Result<FileCopy, StorageError> {
    let source = source_path.to_path_buf();
    let target = target_path.to_path_buf();
    let meta_json = serde_json::to_vec(metadata)?;
    let pin = pin.clone();
    let (_gate, ticket) = commit_gate();
    tokio::task::spawn_blocking(move || {
        use xattr::FileExt;
        // fsio-exempt: a write source, not a probe of the store.
        let mut src = match std::fs::File::open(&source) {
            Ok(f) => f,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Err(StorageError::NotFound(source.display().to_string()))
            }
            Err(e) => return Err(io_to_storage_error(e)),
        };
        let Some(raw) = src
            .get_xattr(crate::storage::xattr_meta::XATTR_NAME)
            .map_err(io_to_storage_error)?
        else {
            return Ok(FileCopy::NoMetadata);
        };
        let current: FileMetadata = serde_json::from_slice(&raw)?;
        if !crate::storage::same_stored_generation(&pin, &current) {
            return Err(StorageError::PreconditionFailed(format!(
                "{} changed before the copy",
                source.display()
            )));
        }
        let mut tmp = dir.temp()?;
        std::io::copy(&mut src, tmp.as_file_mut()).map_err(io_to_storage_error)?;
        xattr_meta::set_metadata_xattr(tmp.path(), &meta_json)?;
        durable_rename(tmp, &target, durability, ticket)?;
        Ok(FileCopy::Copied)
    })
    .await
    .map_err(crate::storage::join_error)?
}

#[cfg(test)]
mod commit_gate_tests {
    use super::*;

    /// B021: once the caller's future is gone (its gate dropped), a
    /// detached blocking write must not rename into place.
    #[test]
    fn a_cancelled_write_never_renames() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("target.bin");
        let tmp = tempfile::NamedTempFile::new_in(dir.path()).unwrap();
        let tmp_path = tmp.path().to_path_buf();
        let (gate, ticket) = commit_gate();
        drop(gate);
        assert!(durable_rename(tmp, &target, Durability::Sync, ticket).is_err());
        assert!(!target.exists(), "a cancelled write renamed into place");
        assert!(
            !tmp_path.exists(),
            "the cancelled temp file was left behind"
        );

        // Without a cancel, the rename lands.
        let tmp = tempfile::NamedTempFile::new_in(dir.path()).unwrap();
        let (_gate, ticket) = commit_gate();
        durable_rename(tmp, &target, Durability::Sync, ticket).unwrap();
        assert!(target.exists());
    }
}
