// SPDX-License-Identifier: BUSL-1.1

//! The things that an admin request names and that another admin can delete.
//!
//! The admin API answers a request for a missing one with the code `not_found`, the `entity`
//! slug and the sentence `This <noun> no longer exists.` (`AdminError::gone`). The admin UI keeps
//! the same table in `adminFailure.ts`; a unit test there compares both.

/// An item that an admin acts on and that can be gone.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AdminEntity {
    User,
    Group,
    Provider,
    MappingRule,
    ExternalIdentity,
    Session,
    Backend,
    Bucket,
    Job,
    Rule,
    Event,
    Destination,
    HeldRow,
}

impl AdminEntity {
    pub const ALL: [AdminEntity; 13] = [
        Self::User,
        Self::Group,
        Self::Provider,
        Self::MappingRule,
        Self::ExternalIdentity,
        Self::Session,
        Self::Backend,
        Self::Bucket,
        Self::Job,
        Self::Rule,
        Self::Event,
        Self::Destination,
        Self::HeldRow,
    ];

    /// The machine name in the `entity` field of the error body.
    pub const fn slug(self) -> &'static str {
        match self {
            Self::User => "user",
            Self::Group => "group",
            Self::Provider => "provider",
            Self::MappingRule => "mapping_rule",
            Self::ExternalIdentity => "external_identity",
            Self::Session => "session",
            Self::Backend => "backend",
            Self::Bucket => "bucket",
            Self::Job => "job",
            Self::Rule => "rule",
            Self::Event => "event",
            Self::Destination => "destination",
            Self::HeldRow => "held_row",
        }
    }

    /// The word in the sentence `This <noun> no longer exists.`
    pub const fn noun(self) -> &'static str {
        match self {
            Self::User => "user",
            Self::Group => "group",
            Self::Provider => "provider",
            Self::MappingRule => "mapping rule",
            Self::ExternalIdentity => "external identity",
            Self::Session => "session",
            Self::Backend => "backend",
            Self::Bucket => "bucket",
            Self::Job => "job",
            Self::Rule => "rule",
            Self::Event => "event",
            Self::Destination => "event destination",
            Self::HeldRow => "change",
        }
    }

    /// The sentence of a missing item.
    pub fn gone_sentence(self) -> String {
        format!("This {} no longer exists.", self.noun())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_entity_has_a_distinct_slug_and_a_sentence() {
        let mut slugs: Vec<_> = AdminEntity::ALL.iter().map(|e| e.slug()).collect();
        slugs.sort_unstable();
        slugs.dedup();
        assert_eq!(slugs.len(), AdminEntity::ALL.len());
        assert_eq!(
            AdminEntity::MappingRule.gone_sentence(),
            "This mapping rule no longer exists."
        );
    }
}
