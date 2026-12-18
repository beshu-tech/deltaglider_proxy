// SPDX-License-Identifier: BUSL-1.1

//! THE way to a backend's data directory: [`Gate::served`]. A [`Served`]
//! exists only after the root held its [`fsio::ROOT_MARKER`] and passed the
//! set-up (xattr check, case probe). A root that adoption refused is set up
//! by the first request that finds the marker: no restart, no config apply.

use super::{
    case_insensitive_warning, fsio, probe_case_insensitive, root, treat_as_case_insensitive,
};
use crate::storage::StorageError;
use std::path::PathBuf;

/// A data directory that this backend serves: its marker was there and its
/// set-up ran. After the set-up nothing checks the marker again except the
/// missing-bucket and empty-walk checks (`fsio::missing_bucket`,
/// `fsio::walk_dir`, `fsio::root_present`).
pub(super) struct Served {
    root: fsio::Root,
    /// The data directory ignores letter case: a case variant of a reserved
    /// name is then the proxy's own file (`check_path_segments`).
    case_insensitive: bool,
}

impl Served {
    /// A failed set-up is `Unavailable` (503) with its reason, and the
    /// running health probe checks it again until it passes.
    async fn set_up(root: fsio::Root) -> Result<Self, StorageError> {
        let checked = fsio::xattr_supported(&root).await;
        root::note_set_up(&root, checked.as_ref().err().map(ToString::to_string));
        checked.map_err(|e| root::set_up_refusal(&root, &e))?;
        let dir = root.to_path_buf();
        let probe = tokio::task::spawn_blocking(move || probe_case_insensitive(&dir))
            .await
            .map_err(crate::storage::join_error)?;
        if let Some(warning) = case_insensitive_warning(&root, &probe) {
            tracing::warn!("{warning}");
        }
        Ok(Self {
            case_insensitive: treat_as_case_insensitive(&probe),
            root,
        })
    }

    pub(super) fn root(&self) -> &fsio::Root {
        &self.root
    }

    pub(super) fn case_insensitive(&self) -> bool {
        self.case_insensitive
    }

    #[cfg(test)]
    pub(super) fn set_case_insensitive(&mut self, case_insensitive: bool) {
        self.case_insensitive = case_insensitive;
    }
}

/// The root of a backend and, once set up, its [`Served`] state.
pub(super) struct Gate {
    root: fsio::Root,
    served: tokio::sync::OnceCell<Served>,
}

impl Gate {
    /// Applies the adoption rule; an adopted root is set up at once.
    pub(super) async fn new(path: PathBuf) -> Result<Self, StorageError> {
        let gate = Self {
            root: fsio::Root::new(path),
            served: tokio::sync::OnceCell::new(),
        };
        if root::adopt_root(&gate.root).await?.is_ok() {
            let served = Served::set_up(gate.root.clone()).await?;
            let _ = gate.served.set(served);
        }
        Ok(gate)
    }

    pub(super) fn report_as(&mut self, name: String, fingerprint: String) {
        if let Some(served) = self.served.get_mut() {
            served.root.report_as(name.clone(), fingerprint.clone());
        }
        self.root.report_as(name, fingerprint);
    }

    /// The configured root, served or not (identity only, never I/O).
    pub(super) fn root(&self) -> &fsio::Root {
        &self.root
    }

    /// The served state, if set up already (sync callers).
    pub(super) fn get(&self) -> Option<&Served> {
        self.served.get()
    }

    #[cfg(test)]
    pub(super) fn get_mut(&mut self) -> Option<&mut Served> {
        self.served.get_mut()
    }

    /// The served state; the first call that finds the marker sets it up.
    /// No marker yet, or a failed set-up: `Unavailable` (503), reported to
    /// the health state.
    pub(super) async fn served(&self) -> Result<&Served, StorageError> {
        if let Some(served) = self.served.get() {
            return Ok(served);
        }
        self.served
            .get_or_try_init(|| async {
                fsio::root_present(&self.root).await?;
                let served = Served::set_up(self.root.clone()).await.inspect_err(|e| {
                    fsio::report_down(&self.root, e);
                })?;
                root::note_served(&self.root);
                Ok(served)
            })
            .await
    }
}
