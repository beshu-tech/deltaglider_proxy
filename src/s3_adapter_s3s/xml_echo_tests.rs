// SPDX-License-Identifier: BUSL-1.1

//! R23-3: no answer echoes a character that XML cannot carry (s3s answers 500).
//! One row per echoed field of each answer.

use super::*;

fn code_of(err: &s3s::S3Error) -> String {
    err.code().as_str().to_string()
}

fn page(key: &str, prefix: &str) -> crate::deltaglider::ListObjectsPage {
    crate::deltaglider::ListObjectsPage {
        objects: vec![(
            key.to_string(),
            FileMetadata::new_passthrough(key.into(), "sha".into(), "md5".into(), 1, None),
        )],
        common_prefixes: vec![prefix.to_string()],
        is_truncated: false,
        next_continuation_token: None,
        facts_missing_keys: Vec::new(),
    }
}

/// Every field of a LIST answer is refused (400) in plain mode and encoded in url mode.
#[test]
fn every_key_shaped_field_of_a_list_answer_is_refused_or_encoded() {
    let plain = ListKeyEncoding::of(None);
    let url = ListKeyEncoding::of(Some(&s3s::dto::EncodingType::from_static("url")));
    for field in [
        "key",
        "common prefix",
        "prefix",
        "delimiter",
        "marker",
        "next marker",
        "start-after",
        "key marker",
        "next key marker",
    ] {
        let err = plain.apply(field, "a\u{1}b".into()).unwrap_err();
        assert_eq!(code_of(&err), "InvalidArgument", "{field}");
        let said = err.message().unwrap();
        assert!(said.contains(field) && said.contains("⟨U+0001⟩"), "{said}");
        assert!(crate::xml_text::first_unsafe(said).is_none(), "{said}");
        assert_eq!(url.apply(field, "a\u{1}b".into()).unwrap(), "a%01b");
        assert_eq!(plain.apply(field, "a b\té".into()).unwrap(), "a b\té");
    }
}

/// The page builder of ListObjectsV2 refuses a STORED key and a stored folder
/// that hold such a character (a filesystem key written before, or by a job).
#[test]
fn a_listed_key_or_folder_with_a_control_character_is_refused_in_plain_mode() {
    let input = |encoding: Option<&str>| s3s::dto::ListObjectsV2Input {
        bucket: "bucket".into(),
        encoding_type: encoding.map(|e| s3s::dto::EncodingType::from(e.to_string())),
        ..Default::default()
    };
    for (key, folder) in [("a\u{1}", "ok/"), ("ok", "a\u{1f}/")] {
        let err = list_objects_v2_output_from_page(&input(None), 10, page(key, folder), None)
            .unwrap_err();
        assert_eq!(code_of(&err), "InvalidArgument", "{key:?} {folder:?}");
        let out =
            list_objects_v2_output_from_page(&input(Some("url")), 10, page(key, folder), None)
                .unwrap();
        assert_eq!(out.key_count, Some(2));
    }
}

/// Request values that an answer echoes: a request refuses them up front.
#[test]
fn the_check_of_a_request_names_the_field_and_the_character() {
    let plain = ListKeyEncoding::of(None);
    let ok = plain.check_echoes(&[("prefix", Some("a/")), ("marker", None)]);
    assert!(ok.is_ok());
    let err = plain
        .check_echoes(&[("prefix", Some("a/")), ("start-after", Some("\u{0}"))])
        .unwrap_err();
    assert!(err.message().unwrap().contains("start-after"), "{err:?}");
    assert!(err.message().unwrap().contains("⟨U+0000⟩"), "{err:?}");
}

/// The keys of the multipart answers and of DeleteObjects have no encoding.
#[test]
fn a_carried_key_is_refused_with_the_field_name() {
    assert!(check_carried("key", "a/b é\t").is_ok());
    let err = check_carried("version id", "v\u{7}").unwrap_err();
    assert_eq!(code_of(&err), "InvalidArgument");
    assert!(err.message().unwrap().contains("version id"));
}
