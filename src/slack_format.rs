// SPDX-License-Identifier: BUSL-1.1

//! Slack message formatting for event delivery.
//!
//! An event that goes to a `type: slack` destination is rendered as a Slack
//! message (Block Kit blocks + a `text` fallback for notifications and screen
//! readers). Delivery goes to either an Incoming Webhook URL or the Slack Web
//! API (`chat.postMessage`) — see `event_delivery.rs`. Which events go where
//! is the destination's selector, not this module.
//!
//! This module is PURE: `slack_message` builds a JSON value from an event,
//! unit-tested without any HTTP.

use serde_json::{json, Value};

use crate::event_outbox::EventOutboxRecord;

/// Emoji + human title for an event kind.
fn kind_presentation(kind: &str) -> (&'static str, &'static str) {
    match kind {
        "ObjectCreated" => ("📦", "New object"),
        "ObjectCopied" | "ReplicationObjectCopied" => ("📑", "Object copied"),
        "ObjectDeleted" => ("🗑️", "Object deleted"),
        "LifecycleTransitioned" => ("➿", "Lifecycle transition"),
        "LifecycleExpired" => ("⌛", "Lifecycle expiry"),
        _ => ("🔔", "Object event"),
    }
}

/// Humanize a byte count for the message (e.g. 1536 → "1.5 KB").
fn human_size(bytes: i64) -> String {
    if bytes < 0 {
        return "unknown size".to_string();
    }
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut size = bytes as f64;
    let mut unit = 0;
    while size >= 1024.0 && unit < UNITS.len() - 1 {
        size /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else {
        format!("{size:.1} {}", UNITS[unit])
    }
}

/// Make `s` safe to put in Slack message text (mrkdwn), and in a code span.
///
/// Slack asks for `&`, `<`, `>` as entities. A backtick cannot be escaped in
/// mrkdwn: one in a key would end the code span and let the rest of the key
/// format the message (F44), so it becomes the look-alike U+02CB. A control
/// character (a newline starts a new mrkdwn line, where `>` or three
/// backticks mean something) becomes U+FFFD.
fn escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '`' => out.push('\u{02CB}'),
            c if c.is_control() => out.push('\u{FFFD}'),
            c => out.push(c),
        }
    }
    out
}

/// Build the Slack message body (without `channel`/`username` — the delivery
/// layer adds those). Returns `{ text, blocks }`:
/// - `text` is the screen-reader / notification fallback.
/// - `blocks` is the rich Block Kit rendering (header + section + context).
pub fn slack_message(event: &EventOutboxRecord) -> Value {
    if event.kind == crate::event_delivery::TEST_EVENT_KIND {
        let text = "🧪 Test message from DeltaGlider Proxy. No object changed.";
        return json!({
            "text": text,
            "blocks": [{ "type": "section", "text": { "type": "mrkdwn", "text": text } }]
        });
    }
    let (emoji, title) = kind_presentation(&event.kind);
    let bucket = escape(&event.bucket);
    let key = escape(&event.key);

    // Pull optional details from the event payload (ObjectCreated carries these).
    let size = event
        .payload
        .get("content_length")
        .and_then(|v| v.as_i64())
        .map(human_size);
    let storage = event
        .payload
        .get("storage_type")
        .and_then(|v| v.as_str())
        .map(escape);
    let etag = event
        .payload
        .get("etag")
        .and_then(|v| v.as_str())
        .map(|e| escape(e.trim_matches('"')));

    // Plain-text fallback (accessibility / notification preview).
    let mut text = format!("{emoji} {title}: {bucket}/{key}");
    if let Some(s) = &size {
        text.push_str(&format!(" ({s})"));
    }

    // Context line: storage strategy · etag · timestamp.
    let mut context_bits: Vec<String> = Vec::new();
    if let Some(s) = &storage {
        context_bits.push(format!("storage: {s}"));
    }
    if let Some(e) = &etag {
        let short = crate::security::str_prefix(e, 12);
        context_bits.push(format!("etag: {short}"));
    }
    context_bits.push(format!("at: {}", iso8601(event.occurred_at)));

    let mut section_text = format!("*{bucket}*/`{key}`");
    if let Some(s) = &size {
        section_text.push_str(&format!("\nSize: *{s}*"));
    }

    json!({
        "text": text,
        "blocks": [
            {
                "type": "header",
                "text": { "type": "plain_text", "text": format!("{emoji} {title}"), "emoji": true }
            },
            {
                "type": "section",
                "text": { "type": "mrkdwn", "text": section_text }
            },
            {
                "type": "context",
                "elements": [
                    { "type": "mrkdwn", "text": context_bits.join("  ·  ") }
                ]
            }
        ]
    })
}

/// Format a unix timestamp as ISO-8601 UTC (no chrono dependency churn — we use
/// the same approach as the audit log).
fn iso8601(unix_secs: i64) -> String {
    use chrono::{TimeZone, Utc};
    Utc.timestamp_opt(unix_secs, 0)
        .single()
        .map(|dt| dt.format("%Y-%m-%dT%H:%M:%SZ").to_string())
        .unwrap_or_else(|| unix_secs.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rec(kind: &str, bucket: &str, key: &str, payload: Value) -> EventOutboxRecord {
        EventOutboxRecord {
            id: 1,
            kind: kind.to_string(),
            bucket: bucket.to_string(),
            key: key.to_string(),
            source: "s3_api".to_string(),
            occurred_at: 1_700_000_000,
            payload,
            status: "pending".to_string(),
            attempts: 0,
            next_attempt_at: None,
            claimed_by: None,
            claimed_at: None,
            delivered_at: None,
            last_error: None,
            created_at: 0,
        }
    }

    /// F44 (epic #142): the key sits in one code span. A backtick in the
    /// key closed the span and let the rest of the key format the message.
    #[test]
    fn a_backtick_in_a_key_does_not_end_the_code_span() {
        let msg = slack_message(&rec("ObjectCreated", "b", "x`*bold*<!channel>", json!({})));
        let section = msg["blocks"][1]["text"]["text"].as_str().unwrap();
        assert_eq!(section.matches('`').count(), 2, "{section}");
        assert!(!section.contains("<!channel>"), "{section}");
    }

    proptest::proptest! {
        /// For any key, bucket and payload text: the section holds exactly
        /// the two backticks of its code span, no raw `<`, `>` or `&` that
        /// is not an entity, and no control character (a newline would
        /// start a new mrkdwn line). The whole message is JSON that parses
        /// back to itself.
        #[test]
        fn a_key_cannot_break_the_message(
            key in "\\PC*|[\\x00-\\x7f`*_~<>&\\n\\r]{0,30}",
            bucket in "[ -~]{0,20}",
            storage in "[ -~`\\n]{0,10}",
        ) {
            let msg = slack_message(
                &rec("ObjectCreated", &bucket, &key, json!({"storage_type": storage}))
            );
            let section = msg["blocks"][1]["text"]["text"].as_str().unwrap();
            proptest::prop_assert_eq!(section.matches('`').count(), 2, "{}", section);
            for text in [
                section,
                msg["text"].as_str().unwrap(),
                msg["blocks"][2]["elements"][0]["text"].as_str().unwrap(),
            ] {
                proptest::prop_assert!(!text.chars().any(|c| c == '\r'), "{text:?}");
                let stripped = text
                    .replace("&amp;", "")
                    .replace("&lt;", "")
                    .replace("&gt;", "");
                proptest::prop_assert!(
                    !stripped.contains(['<', '>', '&']),
                    "{text:?}"
                );
            }
            // Only the block text may hold a newline: the one we add.
            proptest::prop_assert!(section.matches('\n').count() <= 1, "{section:?}");
            let round: Value = serde_json::from_str(&msg.to_string()).unwrap();
            proptest::prop_assert_eq!(round, msg);
        }
    }

    #[test]
    fn human_size_units() {
        assert_eq!(human_size(0), "0 B");
        assert_eq!(human_size(512), "512 B");
        assert_eq!(human_size(1536), "1.5 KB");
        assert_eq!(human_size(5 * 1024 * 1024), "5.0 MB");
        assert_eq!(human_size(-1), "unknown size");
    }

    #[test]
    fn message_has_text_fallback_and_blocks() {
        let e = rec(
            "ObjectCreated",
            "builds",
            "ror/1.0/app.zip",
            json!({ "content_length": 1536, "storage_type": "delta", "etag": "\"abc123def456gh\"" }),
        );
        let m = slack_message(&e);
        let text = m["text"].as_str().unwrap();
        assert!(text.contains("New object"), "text fallback: {text}");
        assert!(text.contains("builds/ror/1.0/app.zip"));
        assert!(text.contains("1.5 KB"));
        let blocks = m["blocks"].as_array().unwrap();
        assert_eq!(blocks[0]["type"], "header");
        assert_eq!(blocks[1]["type"], "section");
        assert_eq!(blocks[2]["type"], "context");
        // section carries bucket/key + size; context carries storage + etag (truncated) + ts.
        let section = blocks[1]["text"]["text"].as_str().unwrap();
        assert!(section.contains("*builds*"));
        assert!(section.contains("`ror/1.0/app.zip`"));
        let ctx = blocks[2]["elements"][0]["text"].as_str().unwrap();
        assert!(ctx.contains("storage: delta"));
        assert!(ctx.contains("etag: abc123def456")); // 12-char truncation, quotes stripped
        assert!(ctx.contains("2023-11-14")); // iso8601 of 1_700_000_000
    }

    #[test]
    fn message_escapes_mrkdwn_special_chars() {
        let e = rec("ObjectCreated", "b<ad", "a&b>c", json!({}));
        let m = slack_message(&e);
        let text = m["text"].as_str().unwrap();
        assert!(text.contains("b&lt;ad"));
        assert!(text.contains("a&amp;b&gt;c"));
    }
}
