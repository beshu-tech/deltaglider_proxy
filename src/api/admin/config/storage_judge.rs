// SPDX-License-Identifier: BUSL-1.1

//! The storage-change gate of a forward admin write
//! ([`crate::config::Config::storage_changes`]). Every forward write is judged:
//! no constructor turns the gate off (rollbacks and the migrate flip are not forward writes).

/// The storage-change gate of one write: the tokens the endpoint itself confirms.
#[derive(Debug, Clone)]
pub(crate) struct StorageJudge {
    /// The tokens the endpoint confirms (create bucket).
    own: Vec<String>,
}

impl StorageJudge {
    /// A write that confirms nothing itself.
    pub(crate) fn judged() -> Self {
        Self { own: Vec::new() }
    }

    /// A write that confirms the row of its own subject (`bucket:<name>` of a create).
    pub(crate) fn judged_confirming(token: String) -> Self {
        Self { own: vec![token] }
    }

    /// The endpoint's own confirmed tokens.
    pub(crate) fn own_tokens(&self) -> &[String] {
        &self.own
    }
}
