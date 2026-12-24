// SPDX-License-Identifier: BUSL-1.1

//! The characters an S3 XML response cannot carry (the s3s serializer answers
//! 500 for one), and the one way the proxy shows them: `⟨U+0001⟩`, as the UI does.

use std::borrow::Cow;

/// Whether XML 1.0 (and so s3s) cannot carry `c`: below U+0020, except tab, newline and CR.
pub fn is_unsafe(c: char) -> bool {
    c < ' ' && !matches!(c, '\t' | '\n' | '\r')
}

/// The first character of `text` that an XML response cannot carry.
pub fn first_unsafe(text: &str) -> Option<char> {
    text.chars().find(|c| is_unsafe(*c))
}

/// `c` as text that any response can carry: `⟨U+0001⟩`.
pub fn show(c: char) -> String {
    format!("⟨U+{:04X}⟩", c as u32)
}

/// `text` with every character that XML cannot carry shown by [`show`].
pub fn neutralise(text: &str) -> Cow<'_, str> {
    if first_unsafe(text).is_none() {
        return Cow::Borrowed(text);
    }
    Cow::Owned(
        text.chars()
            .map(|c| if is_unsafe(c) { show(c) } else { c.to_string() })
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_unsafe_set_is_what_the_s3s_serializer_refuses() {
        for code in 0u32..0x80 {
            let c = char::from_u32(code).unwrap();
            let s3s_refuses = code < 0x20 && !matches!(code, 9 | 10 | 13);
            assert_eq!(is_unsafe(c), s3s_refuses, "U+{code:04X}");
        }
        assert!(!is_unsafe('\u{202E}'), "bidi marks are the UI's concern");
    }

    #[test]
    fn neutralise_shows_each_unsafe_character_and_borrows_clean_text() {
        assert_eq!(neutralise("a\u{1}b\u{1f}c\td"), "a⟨U+0001⟩b⟨U+001F⟩c\td");
        assert!(matches!(neutralise("plain/key é"), Cow::Borrowed(_)));
    }
}
