// SPDX-License-Identifier: BUSL-1.1

//! Whether a forward admin write meets the storage-change gate
//! ([`crate::config::Config::storage_changes`]). Only [`StorageJudge::for_backup_restore`]
//! turns it off (guard `the_storage_judge_is_off_only_for_the_backup_restore`).

/// The storage-change gate of one write. `Inner` is private: no other site makes `NotJudged`.
#[derive(Debug, Clone)]
pub(crate) struct StorageJudge(Inner);

#[derive(Debug, Clone)]
enum Inner {
    /// Judged; `own` = the tokens the endpoint itself confirms (create bucket).
    Judged {
        own: Vec<String>,
    },
    NotJudged,
}

impl StorageJudge {
    /// Every write but the backup restore.
    pub(crate) fn judged() -> Self {
        Self(Inner::Judged { own: Vec::new() })
    }

    /// A write that confirms the row of its own subject (`bucket:<name>` of a create).
    pub(crate) fn judged_confirming(token: String) -> Self {
        Self(Inner::Judged { own: vec![token] })
    }

    /// The backup restore: not judged (followups F1).
    pub(crate) fn for_backup_restore() -> Self {
        Self(Inner::NotJudged)
    }

    /// `None` = not judged; else the endpoint's own confirmed tokens.
    pub(crate) fn own_tokens(&self) -> Option<&[String]> {
        match &self.0 {
            Inner::Judged { own } => Some(own),
            Inner::NotJudged => None,
        }
    }
}
