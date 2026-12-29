// SPDX-License-Identifier: BUSL-1.1

//! THE name rule of external authentication providers and storage backends,
//! and the two types that hold a name that passed it.
//!
//! A name is 1 to 64 characters, each a letter, a digit, `.`, `-` or `_`,
//! and not `.` or `..`. It is safe as a URL path segment
//! (`/oauth/authorize/{name}`, `/_/api/admin/backends/{name}`), in the
//! `provider:user` identity form and in `backend:<name>` tokens. A backend
//! name maps to `DGP_BACKEND_<NAME>_*` variables through
//! [`BackendName::encryption_env_names`], which folds case and `-`/`.`; a config
//! with two backends that map to one variable does not load. The GUI checks
//! the same rule (`configNameError` in `demo/s3-browser/ui/src/configName.ts`).
//!
//! [`ProviderName`] and [`BackendName`] have one constructor, `parse`. Serde
//! and the config DB decoder go through it, so every write path (admin API,
//! YAML file, section and document PUT, `config apply`, backup restore,
//! config DB rows) refuses a name outside the rule.

use std::borrow::{Borrow, Cow};
use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

/// Longest provider or backend name.
pub const NAME_MAX_LEN: usize = 64;

/// The characters of a name, as a regex for the JSON schema.
const NAME_PATTERN: &str = "^[A-Za-z0-9_.-]+$";

fn is_name_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-')
}

/// Why `name` breaks the rule, as a sentence that starts with
/// "The {kind} name"; `None` when it passes.
pub fn name_error(kind: &str, name: &str) -> Option<String> {
    let why = if name.is_empty() {
        "cannot be empty".to_string()
    } else if name.chars().count() > NAME_MAX_LEN {
        format!(
            "is too long: the limit is {NAME_MAX_LEN} characters, and this name has {}",
            name.chars().count()
        )
    } else if !name.chars().all(is_name_char) {
        // Quoted, so a config file with several names says which one.
        format!(
            "{name:?} can contain only letters, digits, dots (.), dashes (-) and underscores (_)"
        )
    } else if matches!(name, "." | "..") {
        "cannot be one dot (.) or two dots (..)".to_string()
    } else {
        return None;
    };
    Some(format!("The {kind} name {why}."))
}

macro_rules! checked_name {
    ($(#[$doc:meta])* $ty:ident, $kind:literal) => {
        $(#[$doc])*
        #[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
        #[serde(try_from = "String", into = "String")]
        pub struct $ty(String);

        impl $ty {
            /// The words that start this kind's refusal sentence.
            pub const KIND: &'static str = $kind;

            /// The only constructor: `name` if it passes [`name_error`].
            pub fn parse(name: impl Into<String>) -> Result<Self, String> {
                let name = name.into();
                match name_error(Self::KIND, &name) {
                    None => Ok(Self(name)),
                    Some(why) => Err(why),
                }
            }

            pub fn as_str(&self) -> &str {
                &self.0
            }
        }

        impl TryFrom<String> for $ty {
            type Error = String;
            fn try_from(name: String) -> Result<Self, String> {
                Self::parse(name)
            }
        }

        impl FromStr for $ty {
            type Err = String;
            fn from_str(name: &str) -> Result<Self, String> {
                Self::parse(name)
            }
        }

        impl From<$ty> for String {
            fn from(name: $ty) -> String {
                name.0
            }
        }

        impl std::ops::Deref for $ty {
            type Target = str;
            fn deref(&self) -> &str {
                &self.0
            }
        }

        impl AsRef<str> for $ty {
            fn as_ref(&self) -> &str {
                &self.0
            }
        }

        impl Borrow<str> for $ty {
            fn borrow(&self) -> &str {
                &self.0
            }
        }

        impl fmt::Display for $ty {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(&self.0)
            }
        }

        impl PartialEq<str> for $ty {
            fn eq(&self, other: &str) -> bool {
                self.0 == other
            }
        }

        impl PartialEq<&str> for $ty {
            fn eq(&self, other: &&str) -> bool {
                self.0 == *other
            }
        }

        impl PartialEq<String> for $ty {
            fn eq(&self, other: &String) -> bool {
                &self.0 == other
            }
        }

        impl PartialEq<$ty> for String {
            fn eq(&self, other: &$ty) -> bool {
                self == &other.0
            }
        }

        impl PartialEq<$ty> for &str {
            fn eq(&self, other: &$ty) -> bool {
                *self == other.0
            }
        }

        impl schemars::JsonSchema for $ty {
            fn inline_schema() -> bool {
                true
            }
            fn schema_name() -> Cow<'static, str> {
                Cow::Borrowed(stringify!($ty))
            }
            fn json_schema(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
                schemars::json_schema!({
                    "type": "string",
                    "minLength": 1,
                    "maxLength": NAME_MAX_LEN,
                    "pattern": NAME_PATTERN,
                })
            }
        }

        impl rusqlite::types::ToSql for $ty {
            fn to_sql(&self) -> rusqlite::Result<rusqlite::types::ToSqlOutput<'_>> {
                self.0.to_sql()
            }
        }

        impl rusqlite::types::FromSql for $ty {
            fn column_result(
                value: rusqlite::types::ValueRef<'_>,
            ) -> rusqlite::types::FromSqlResult<Self> {
                let name = String::column_result(value)?;
                Self::parse(name).map_err(|why| rusqlite::types::FromSqlError::Other(why.into()))
            }
        }
    };
}

checked_name!(
    /// The name of an external authentication (OAuth/OIDC) provider.
    ProviderName,
    "authentication provider"
);

checked_name!(
    /// The name of a storage backend.
    BackendName,
    "backend"
);

impl BackendName {
    /// `(encryption key variable, SSE-KMS key id variable)` of this backend.
    pub fn encryption_env_names(&self) -> (String, String) {
        backend_encryption_env_names(self)
    }
}

/// THE map from a backend name to its secret variables: uppercase, `-` and `.`
/// become `_`; the backend `default` reads `DGP_ENCRYPTION_KEY` / `DGP_SSE_KMS_KEY_ID`.
/// It folds names together (`eu-archive`, `EU.Archive`), so `Config::check_fatal`
/// refuses two backends that map to one pair.
pub(crate) fn backend_encryption_env_names(name: &str) -> (String, String) {
    if name == crate::config::DEFAULT_BACKEND {
        return ("DGP_ENCRYPTION_KEY".into(), "DGP_SSE_KMS_KEY_ID".into());
    }
    let suffix: String = name
        .chars()
        .map(|c| match c {
            '-' | '.' => '_',
            c => c.to_ascii_uppercase(),
        })
        .collect();
    (
        format!("DGP_BACKEND_{suffix}_ENCRYPTION_KEY"),
        format!("DGP_BACKEND_{suffix}_SSE_KMS_KEY_ID"),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_names_inside_the_rule() {
        for ok in [
            "google",
            "corp-okta",
            "a",
            "A.b_c-9",
            "..a",
            &"x".repeat(64),
        ] {
            assert_eq!(name_error("backend", ok), None, "{ok:?}");
            assert!(ProviderName::parse(ok).is_ok());
            assert!(BackendName::parse(ok).is_ok());
        }
    }

    #[test]
    fn refuses_each_kind_of_bad_name_with_its_sentence() {
        let long = "x".repeat(65);
        let cases = [
            ("", "The backend name cannot be empty."),
            (
                long.as_str(),
                "The backend name is too long: the limit is 64 characters, and this name has 65.",
            ),
            (
                "a:b/c?d#e%2F",
                "The backend name \"a:b/c?d#e%2F\" can contain only letters, digits, dots (.), dashes (-) and underscores (_).",
            ),
            (
                "has space",
                "The backend name \"has space\" can contain only letters, digits, dots (.), dashes (-) and underscores (_).",
            ),
            (
                "<img src=x>",
                "The backend name \"<img src=x>\" can contain only letters, digits, dots (.), dashes (-) and underscores (_).",
            ),
            ("é", "The backend name \"é\" can contain only letters, digits, dots (.), dashes (-) and underscores (_)."),
            (".", "The backend name cannot be one dot (.) or two dots (..)."),
            ("..", "The backend name cannot be one dot (.) or two dots (..)."),
        ];
        for (name, want) in cases {
            assert_eq!(BackendName::parse(name).unwrap_err(), want, "{name:?}");
        }
        assert_eq!(
            ProviderName::parse("a:b").unwrap_err(),
            "The authentication provider name \"a:b\" can contain only letters, digits, dots (.), dashes (-) and underscores (_)."
        );
    }

    #[test]
    fn serde_refuses_a_bad_name_and_round_trips_a_good_one() {
        let err = serde_json::from_str::<ProviderName>("\"a b\"").unwrap_err();
        assert!(
            err.to_string()
                .starts_with("The authentication provider name"),
            "{err}"
        );
        let name: BackendName = serde_yaml::from_str("eu-archive").unwrap();
        assert_eq!(name, "eu-archive");
        assert_eq!(serde_json::to_string(&name).unwrap(), "\"eu-archive\"");
    }

    #[test]
    fn the_config_db_decoder_refuses_a_bad_name() {
        let conn = crate::sqlite_open::open_in_memory().unwrap();
        let good: ProviderName = conn.query_row("SELECT 'corp'", [], |r| r.get(0)).unwrap();
        assert_eq!(good, "corp");
        let bad = conn.query_row("SELECT 'a:b'", [], |r| r.get::<_, ProviderName>(0));
        assert!(bad.is_err());
    }
}
