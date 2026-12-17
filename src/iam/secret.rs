// SPDX-License-Identifier: BUSL-1.1

//! THE rule for a secret that a credential may sign with: at least one
//! visible character, and no unresolved `${env:…}` reference. [`UsableSecret`] is the
//! only way to store one; [`super::IamIndex`] applies the same rule to every
//! row it loads, so a stored secret that breaks it never authenticates.

use std::fmt;

/// A secret access key that passed [`UsableSecret::new`]. The field is
/// private: no other constructor exists.
#[derive(Clone, PartialEq, Eq)]
pub struct UsableSecret(String);

/// Why a secret is refused. The text never holds the value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnusableSecret {
    Empty,
    EnvReference,
}

impl fmt::Display for UnusableSecret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Empty => "the secret access key must not be empty",
            Self::EnvReference => {
                "the secret access key holds an unresolved ${env:…} reference, not a value"
            }
        })
    }
}

impl std::error::Error for UnusableSecret {}

impl UsableSecret {
    /// The one constructor: refuses a value with no visible character and
    /// one that holds `${env:`.
    pub fn new(secret: impl Into<String>) -> Result<Self, UnusableSecret> {
        let secret = secret.into();
        check(&secret)?;
        Ok(Self(secret))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for UsableSecret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("UsableSecret(<redacted>)")
    }
}

/// Pure: the rule of [`UsableSecret::new`] for a value that is only read.
pub fn check(secret: &str) -> Result<(), UnusableSecret> {
    if !secret.chars().any(is_visible) {
        Err(UnusableSecret::Empty)
    } else if secret.contains("${env:") {
        Err(UnusableSecret::EnvReference)
    } else {
        Ok(())
    }
}

/// Pure: a character that shows: not whitespace, not a control character,
/// not a zero-width, format, filler or variation-selector code point.
fn is_visible(c: char) -> bool {
    !(c.is_whitespace()
        || c.is_control()
        || matches!(c,
            '\u{00AD}' | '\u{034F}' | '\u{061C}' | '\u{115F}' | '\u{1160}' | '\u{17B4}'
            | '\u{17B5}' | '\u{180B}'..='\u{180F}' | '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}' | '\u{2060}'..='\u{206F}' | '\u{3164}'
            | '\u{FE00}'..='\u{FE0F}' | '\u{FEFF}' | '\u{FFA0}' | '\u{FFF0}'..='\u{FFF8}'
            | '\u{1D173}'..='\u{1D17A}' | '\u{E0000}'..='\u{E0FFF}'))
}

/// Pure: whether a stored secret may sign.
pub fn is_usable(secret: &str) -> bool {
    check(secret).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn the_rule_refuses_empty_blank_and_env_references() {
        for bad in [
            "",
            " ",
            "\t\n",
            "\u{200B}",
            "\u{FEFF}\u{2060}",
            " \u{200D}\u{00A0}\u{3164} ",
            "\u{E0041}\u{FE0F}",
            "${env:ADMIN_SK}",
            "x${env:A}y",
            "${env:A:-d}",
        ] {
            assert!(!is_usable(bad), "{bad:?}");
            assert!(UsableSecret::new(bad).is_err(), "{bad:?}");
        }
        for good in [
            "s",
            " s ",
            "wJalrXUtnFEMI/K7MDENG",
            "$env:X",
            "${iam:username}",
            "\u{200B}k\u{200B}",
            "ключ",
        ] {
            assert!(is_usable(good), "{good:?}");
            assert_eq!(UsableSecret::new(good).unwrap().as_str(), good);
        }
    }

    #[test]
    fn the_debug_text_hides_the_value() {
        let s = UsableSecret::new("very-secret-value").unwrap();
        assert!(!format!("{s:?}").contains("very-secret"));
        assert!(!UnusableSecret::EnvReference.to_string().contains("ADMIN"));
    }

    #[test]
    fn every_invisible_code_point_alone_is_refused() {
        for c in (0..=0x10FFFFu32)
            .filter_map(char::from_u32)
            .filter(|c| !is_visible(*c))
        {
            assert!(!is_usable(&c.to_string()), "{:04X}", c as u32);
        }
        for c in ('a'..='z').chain('0'..='9') {
            assert!(is_visible(c));
        }
    }

    proptest! {
        /// A value with a visible character and no `${env:` is usable; an
        /// ASCII letter or digit is always visible.
        #[test]
        fn non_blank_values_without_env_refs_are_usable(s in "\\PC{0,40}") {
            let expected = s.chars().any(is_visible) && !s.contains("${env:");
            prop_assert_eq!(is_usable(&s), expected);
        }
    }
}
