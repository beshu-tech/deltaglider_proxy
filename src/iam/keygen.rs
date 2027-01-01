// SPDX-License-Identifier: BUSL-1.1

//! Cryptographic key generation for IAM users.

use crate::security::os_rng;
use rand::RngExt;

/// Generate an AWS-like access key ID (20 chars: "AK" + 18 uppercase alphanumeric).
pub fn generate_access_key_id() -> String {
    let mut rng = os_rng();
    let chars: Vec<char> = (0..18)
        .map(|_| {
            let idx = rng.random_range(0..36);
            if idx < 10 {
                (b'0' + idx) as char
            } else {
                (b'A' + idx - 10) as char
            }
        })
        .collect();
    format!("AK{}", chars.iter().collect::<String>())
}

/// Generate an AWS-like secret access key (40 chars, base64-alphabet).
pub fn generate_secret_access_key() -> String {
    let mut rng = os_rng();
    const ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    (0..40)
        .map(|_| ALPHABET[rng.random_range(0..ALPHABET.len())] as char)
        .collect()
}

/// Whether `access_key_id` has a usable format: non-empty, ASCII, no
/// whitespace (a SigV4 `Credential=` field cannot carry anything else).
/// THE check of every admin path that sets a user's access key id: create,
/// clone and rotate (update cannot change the key).
pub fn access_key_id_is_valid(access_key_id: &str) -> bool {
    !access_key_id.is_empty()
        && access_key_id.is_ascii()
        && !access_key_id.contains(char::is_whitespace)
}

/// The prefix of the key that a user gets when a sync merge gave its key to
/// another user (`iam_merge::duplicate_key_stand_in`): it authenticates nothing.
pub const STAND_IN_KEY_PREFIX: &str = "DISABLED-DUPLICATE-";

/// The prefix of a session revocation of a sign-in-created user (`ext:<uid>`).
pub const REVOCATION_KEY_PREFIX: &str = "ext:";

/// Pure: `access_key_id` is a stand-in key, never a usable credential.
pub fn is_stand_in_key(access_key_id: &str) -> bool {
    access_key_id.starts_with(STAND_IN_KEY_PREFIX)
}

/// The fewest characters of an access key id that a caller chooses (AWS: 16;
/// a generated one has 20).
pub const MIN_NEW_ACCESS_KEY_ID_CHARS: usize = 16;

/// Pure: the rule for an access key id that a caller CHOOSES (admin create,
/// rotate, edit): [`access_key_id_is_valid`] and at least
/// [`MIN_NEW_ACCESS_KEY_ID_CHARS`] characters. A stored key id is not checked
/// again, so an older short one still signs.
pub fn access_key_id_is_valid_new(access_key_id: &str) -> bool {
    access_key_id_is_valid(access_key_id)
        && access_key_id.len() >= MIN_NEW_ACCESS_KEY_ID_CHARS
        && !is_reserved_key(access_key_id)
}

/// Pure: an access key id that no caller may choose: `ext:` (the revocation
/// identity of sign-in sessions) or a stand-in key.
pub fn is_reserved_key(access_key_id: &str) -> bool {
    access_key_id.starts_with(REVOCATION_KEY_PREFIX) || is_stand_in_key(access_key_id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn access_key_id_format_check() {
        for ok in ["AKIAEXAMPLE", "ci-uploader", "a", "AK_1.2/x"] {
            assert!(access_key_id_is_valid(ok), "{ok:?}");
        }
        for bad in ["", " ", "AK EXAMPLE", "AK\tX", "AKX\n", "AKé", " AK"] {
            assert!(!access_key_id_is_valid(bad), "{bad:?}");
        }
        assert!(access_key_id_is_valid(&generate_access_key_id()));
    }

    #[test]
    fn a_chosen_access_key_id_has_a_minimum_length_and_a_stored_one_does_not() {
        assert!(!access_key_id_is_valid_new("AB"));
        assert!(!access_key_id_is_valid_new("AKIA56789012345"));
        assert!(access_key_id_is_valid_new("AKIA567890123456"));
        assert!(!access_key_id_is_valid_new("AKIA 67890123456"));
        assert!(access_key_id_is_valid_new(&generate_access_key_id()));
        assert!(!access_key_id_is_valid_new("ext:e-0123456789abcdef"));
        assert!(!access_key_id_is_valid_new(
            "DISABLED-DUPLICATE-0123456789abcdef"
        ));
        assert!(
            access_key_id_is_valid_new("AKIA:5678901234567"),
            "another `:` stays valid"
        );
        assert!(
            access_key_id_is_valid("AB"),
            "an old short key id still signs"
        );
    }

    proptest::proptest! {
        #[test]
        fn access_key_id_check_matches_its_definition(s in "\\PC*|[ \t\na-zé]{0,4}") {
            let want = !s.is_empty() && s.chars().all(|c| c.is_ascii() && !c.is_whitespace());
            proptest::prop_assert_eq!(access_key_id_is_valid(&s), want);
        }
    }

    #[test]
    fn test_access_key_id_format() {
        let key = generate_access_key_id();
        assert_eq!(key.len(), 20);
        assert!(key.starts_with("AK"));
        assert!(key[2..]
            .chars()
            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit()));
    }

    #[test]
    fn test_secret_access_key_format() {
        let key = generate_secret_access_key();
        assert_eq!(key.len(), 40);
        assert!(key
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '+' || c == '/'));
    }

    #[test]
    fn test_keys_are_unique() {
        let k1 = generate_access_key_id();
        let k2 = generate_access_key_id();
        assert_ne!(k1, k2);

        let s1 = generate_secret_access_key();
        let s2 = generate_secret_access_key();
        assert_ne!(s1, s2);
    }
}
