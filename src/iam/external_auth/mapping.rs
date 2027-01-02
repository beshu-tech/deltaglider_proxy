// SPDX-License-Identifier: BUSL-1.1

//! Group mapping evaluation: maps external identity attributes to local group IDs.

use crate::config_db::auth_providers::GroupMappingRule;

use super::types::ExternalIdentityInfo;

/// Evaluate all matching group mapping rules for an external identity.
/// Returns a deduplicated list of group IDs the identity should be assigned to.
///
/// Rules are evaluated in priority order (already sorted by ConfigDb).
/// All matching rules contribute (union of groups, not first-match-wins).
///
/// Callers SHOULD pre-filter with [`filter_rules_for_email_verification`] so an
/// unverified email can't bootstrap a group grant via an email-based rule
/// (the email claim is only trustworthy when `email_verified == true`).
pub fn evaluate_mappings(
    rules: &[GroupMappingRule],
    identity: &ExternalIdentityInfo,
    provider_id: i64,
) -> Vec<i64> {
    collect_matching_groups(rules, identity, Some(provider_id))
}

/// True iff `rule` keys its match on the `email` claim (and thus must NOT fire
/// when the identity's email is unverified — an unverified email is attacker-
/// controllable on IdPs that allow self-service signup). The four `email_*`
/// match types read `identity.email`; so does a `claim_value` rule whose
/// `match_field` is the `email` claim — that path reads the same attacker-
/// controllable value, so it MUST be gated too (a `claim_value`+`email` rule was
/// previously a bypass). Any other `claim_value` field (or unknown type) keys on
/// a claim whose trust is independent of email verification and is left alone.
/// Pure so the gate is unit-testable without a DB / IdP.
pub fn rule_keys_on_email(rule: &GroupMappingRule) -> bool {
    matches!(
        rule.match_type.as_str(),
        "email_exact" | "email_domain" | "email_glob" | "email_regex"
    ) || (rule.match_type == "claim_value" && rule.match_field.eq_ignore_ascii_case("email"))
}

/// SECURITY GATE: drop email-based mapping rules when the identity's email is
/// NOT verified. An unverified email must never bootstrap a local group grant
/// (a self-service-IdP attacker could register `admin@corp.com` unverified and
/// land in an `*@corp.com → administrators` rule). Non-email rules
/// (`claim_value` on a verified-claim field, etc.) are unaffected — their trust
/// is independent of email verification. Login still succeeds as a bare
/// authenticated identity with no email-derived groups; only the mapping is
/// gated, not authentication. Pure, so a unit test covers the truth table.
pub fn filter_rules_for_email_verification(
    rules: &[GroupMappingRule],
    identity: &ExternalIdentityInfo,
) -> Vec<GroupMappingRule> {
    if identity.email_verified {
        return rules.to_vec();
    }
    rules
        .iter()
        .filter(|r| !rule_keys_on_email(r))
        .cloned()
        .collect()
}

/// Claims that change at every sign-in: never stored, so never matched.
pub const DROPPED_CLAIMS: [&str; 13] = [
    "iat",
    "exp",
    "nbf",
    "auth_time",
    "nonce",
    "at_hash",
    "c_hash",
    "jti",
    "sid",
    "session_state",
    "uti",
    "rh",
    "aio",
];

/// Pure: a claim that [`stored_claims`] drops (any case).
pub fn is_dropped_claim(field: &str) -> bool {
    DROPPED_CLAIMS.iter().any(|c| c.eq_ignore_ascii_case(field))
}

/// THE stored form of a sign-in's claims: no per-login claim, every string array sorted.
pub fn stored_claims(raw: &serde_json::Value) -> serde_json::Value {
    fn sorted(v: &serde_json::Value) -> serde_json::Value {
        match v {
            serde_json::Value::Array(items) if items.iter().all(|i| i.is_string()) => {
                let mut items = items.clone();
                items.sort_by(|a, b| a.as_str().cmp(&b.as_str()));
                serde_json::Value::Array(items)
            }
            serde_json::Value::Array(items) => {
                serde_json::Value::Array(items.iter().map(sorted).collect())
            }
            serde_json::Value::Object(map) => {
                serde_json::Value::Object(map.iter().map(|(k, v)| (k.clone(), sorted(v))).collect())
            }
            other => other.clone(),
        }
    }
    match raw {
        serde_json::Value::Object(map) => serde_json::Value::Object(
            map.iter()
                .filter(|(k, _)| !is_dropped_claim(k))
                .map(|(k, v)| (k.clone(), sorted(v)))
                .collect(),
        ),
        other => sorted(other),
    }
}

/// The set of valid `match_type` discriminants for a group mapping rule.
pub const VALID_MATCH_TYPES: &[&str] = &[
    "email_exact",
    "email_domain",
    "email_glob",
    "email_regex",
    "claim_value",
];

/// The longest `email_regex` pattern, in characters (the admin UI shows the same limit).
pub const MAX_EMAIL_REGEX_CHARS: usize = 256;

/// THE check of a mapping rule (admin API, YAML, backup restore, kept-aside restore): a known
/// `match_type`, a `claim_value` rule with a claim name and a value, an `email_regex` that
/// compiles and is at most [`MAX_EMAIL_REGEX_CHARS`] long, and a `match_field` that is stored.
pub fn check_rule(match_type: &str, match_field: &str, match_value: &str) -> Result<(), String> {
    if !VALID_MATCH_TYPES.contains(&match_type) {
        return Err(format!("invalid match_type: {match_type}"));
    }
    if match_type == "claim_value" && match_field.trim().is_empty() {
        return Err("a claim_value rule needs match_field, the name of the claim".into());
    }
    if match_type == "claim_value" && match_value.trim().is_empty() {
        return Err("a claim_value rule needs match_value, the value of the claim".into());
    }
    if match_type == "email_regex" && match_value.chars().count() > MAX_EMAIL_REGEX_CHARS {
        return Err(format!(
            "the email_regex pattern is longer than {MAX_EMAIL_REGEX_CHARS} characters"
        ));
    }
    if match_type == "email_regex" && compile_email_regex(match_value).is_err() {
        return Err(format!("invalid email_regex pattern: {match_value}"));
    }
    if is_dropped_claim(match_field) {
        return Err(format!(
            "match_field `{match_field}` is a claim that changes at every sign-in and is not \
             stored, so no rule can match it"
        ));
    }
    Ok(())
}

/// Preview which groups an email would match against.
/// Used by the admin UI preview feature. Does not require a full identity —
/// constructs a minimal one from just the email.
pub fn preview_email_mappings(rules: &[GroupMappingRule], email: &str) -> Vec<i64> {
    let identity = ExternalIdentityInfo {
        subject: String::new(),
        email: Some(email.to_string()),
        email_verified: true,
        name: None,
        groups: Vec::new(),
        raw_claims: serde_json::json!({"email": email}),
    };

    // Preview evaluates all rules (provider_id filter skipped)
    collect_matching_groups(rules, &identity, None)
}

/// Core accumulation: iterate rules, apply optional provider_id filter,
/// check match, and collect deduplicated group IDs.
fn collect_matching_groups(
    rules: &[GroupMappingRule],
    identity: &ExternalIdentityInfo,
    provider_id_filter: Option<i64>,
) -> Vec<i64> {
    let mut group_ids: Vec<i64> = Vec::new();

    for rule in rules {
        // Skip rules scoped to a different provider (when filtering)
        if let (Some(filter_id), Some(rule_provider_id)) = (provider_id_filter, rule.provider_id) {
            if rule_provider_id != filter_id {
                continue;
            }
        }

        if matches_rule(rule, identity) && !group_ids.contains(&rule.group_id) {
            group_ids.push(rule.group_id);
        }
    }

    group_ids
}

/// THE compile of an `email_regex` pattern: it must match the whole address
/// (`^(?:pattern)$`), as `email_domain` and `email_glob` do. Validation and
/// matching both call it.
pub(crate) fn compile_email_regex(pattern: &str) -> Result<regex_lite::Regex, regex_lite::Error> {
    // The pattern must compile on its own: `a)|(.*` only compiles once wrapped.
    regex_lite::Regex::new(pattern)?;
    regex_lite::Regex::new(&format!("^(?:{pattern})$"))
}

/// Pure: does whole-address matching change what this pattern matched when it
/// was searched inside the address? True unless it starts with `^` or `.*`
/// and ends with an unescaped `$` or `.*`. A heuristic: it may flag a rule
/// that is fine, never the reverse.
pub(crate) fn email_regex_behaviour_changed(pattern: &str) -> bool {
    let starts = pattern.starts_with('^') || pattern.starts_with(".*");
    let backslashes = pattern
        .strip_suffix('$')
        .map_or(0, |p| p.len() - p.trim_end_matches('\\').len());
    let ends = (pattern.ends_with('$') && backslashes.is_multiple_of(2)) || pattern.ends_with(".*");
    !(starts && ends)
}

/// One warning for each stored `email_regex` rule that whole-address matching
/// changed, so an operator sees which rules to write with `^…$`, and for each
/// rule on a claim that is not stored (it matches nobody).
pub fn warn_stored_rules(rules: &[GroupMappingRule]) {
    for rule in rules {
        if is_dropped_claim(&rule.match_field) {
            tracing::warn!(
                "mapping rule {} (match_field `{}`): the claim changes at every sign-in and \
                 is not stored, so the rule matches nobody. Change or delete the rule.",
                rule.id,
                rule.match_field
            );
        }
        if rule.match_type == "email_regex" && email_regex_behaviour_changed(&rule.match_value) {
            tracing::warn!(
                "mapping rule {} (email_regex `{}`): the pattern now matches the whole address \
                 and no longer a part of it. Write it as ^...$ (or start and end it with .*) \
                 to keep one meaning.",
                rule.id,
                rule.match_value
            );
        }
    }
}

/// Rules with each `email_regex` compiled once, for one index build.
pub struct CompiledRules {
    rules: Vec<(GroupMappingRule, Option<regex_lite::Regex>)>,
}

impl CompiledRules {
    pub fn new(rules: Vec<GroupMappingRule>) -> Self {
        let rules = rules
            .into_iter()
            .map(|r| {
                let re = (r.match_type == "email_regex")
                    .then(|| compile_email_regex(&r.match_value).ok())
                    .flatten();
                (r, re)
            })
            .collect();
        Self { rules }
    }

    /// The groups that `identity`, a link of `provider_id`, gets: rules of other
    /// providers skipped, email rules only for a verified email (as at sign-in).
    pub fn groups_of(&self, identity: &ExternalIdentityInfo, provider_id: i64) -> Vec<i64> {
        let mut out = Vec::new();
        for (rule, re) in &self.rules {
            if rule.provider_id.is_some_and(|p| p != provider_id) {
                continue;
            }
            if !identity.email_verified && rule_keys_on_email(rule) {
                continue;
            }
            if matches_compiled(rule, re.as_ref(), identity) && !out.contains(&rule.group_id) {
                out.push(rule.group_id);
            }
        }
        out
    }
}

fn matches_rule(rule: &GroupMappingRule, identity: &ExternalIdentityInfo) -> bool {
    matches_compiled(rule, None, identity)
}

fn matches_compiled(
    rule: &GroupMappingRule,
    regex: Option<&regex_lite::Regex>,
    identity: &ExternalIdentityInfo,
) -> bool {
    match rule.match_type.as_str() {
        "email_exact" => identity
            .email
            .as_deref()
            .map(|e| e.eq_ignore_ascii_case(&rule.match_value))
            .unwrap_or(false),
        "email_domain" => identity
            .email
            .as_deref()
            .map(|e| {
                let suffix = format!("@{}", rule.match_value);
                e.to_ascii_lowercase()
                    .ends_with(&suffix.to_ascii_lowercase())
            })
            .unwrap_or(false),
        "email_glob" => {
            // Simple wildcard matching: * matches any sequence of characters.
            // e.g., "*@acme.com", "*.engineering@acme.com", "alice@*"
            identity
                .email
                .as_deref()
                .map(|e| {
                    crate::linear_glob::star_match(
                        &rule.match_value.to_ascii_lowercase(),
                        &e.to_ascii_lowercase(),
                    )
                })
                .unwrap_or(false)
        }
        "email_regex" => identity.email.as_deref().is_some_and(|e| match regex {
            Some(re) => re.is_match(e),
            None => compile_email_regex(&rule.match_value).is_ok_and(|re| re.is_match(e)),
        }),
        "claim_value" => {
            // Look up a specific claim field in raw_claims and check if it
            // contains the match_value (supports both string and array claims).
            match identity.raw_claims.get(&rule.match_field) {
                Some(serde_json::Value::String(s)) => s.eq_ignore_ascii_case(&rule.match_value),
                Some(serde_json::Value::Array(arr)) => arr.iter().any(|v| {
                    v.as_str()
                        .map(|s| s.eq_ignore_ascii_case(&rule.match_value))
                        .unwrap_or(false)
                }),
                _ => false,
            }
        }
        _ => {
            tracing::warn!(
                "Unknown match_type '{}' in mapping rule {}",
                rule.match_type,
                rule.id
            );
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_identity(email: &str, claims: serde_json::Value) -> ExternalIdentityInfo {
        make_identity_with_verification(email, true, claims)
    }

    fn make_identity_with_verification(
        email: &str,
        email_verified: bool,
        claims: serde_json::Value,
    ) -> ExternalIdentityInfo {
        ExternalIdentityInfo {
            subject: "sub-123".into(),
            email: Some(email.into()),
            email_verified,
            name: Some("Test User".into()),
            groups: vec![],
            raw_claims: claims,
        }
    }

    fn make_rule(
        id: i64,
        provider_id: Option<i64>,
        match_type: &str,
        match_field: &str,
        match_value: &str,
        group_id: i64,
    ) -> GroupMappingRule {
        GroupMappingRule {
            id,
            provider_id,
            priority: 0,
            match_type: match_type.into(),
            match_field: match_field.into(),
            match_value: match_value.into(),
            group_id,
            created_at: String::new(),
        }
    }

    /// A claim rule needs a claim name and a value, and a regex has a length limit: THE rule check.
    #[test]
    fn a_rule_that_can_never_match_or_a_huge_regex_is_refused() {
        for (field, value) in [("", "ops"), ("  ", "ops"), ("role", ""), ("role", " ")] {
            assert!(
                check_rule("claim_value", field, value).is_err(),
                "{field:?} {value:?}"
            );
        }
        assert!(check_rule("claim_value", "role", "ops").is_ok());
        let at_limit = format!(".*@{}", "a".repeat(MAX_EMAIL_REGEX_CHARS - 3));
        assert!(check_rule("email_regex", "email", &at_limit).is_ok());
        let over = format!("{at_limit}b");
        let e = check_rule("email_regex", "email", &over).unwrap_err();
        assert!(e.contains("256 characters"), "{e}");
    }

    /// A rule on a claim that the link does not store is refused by THE rule check.
    #[test]
    fn a_rule_on_a_claim_that_is_not_stored_is_refused() {
        for field in ["sid", "SID", "nonce", "iat", "aio"] {
            assert!(check_rule("claim_value", field, "x").is_err(), "{field}");
        }
        assert!(check_rule("claim_value", "groups", "x").is_ok());
        assert!(check_rule("claim_value", "acr", "x").is_ok());
        assert!(check_rule("email_exact", "email", "a@b.c").is_ok());
        assert!(check_rule("nope", "email", "x").is_err());
        let stored = stored_claims(&serde_json::json!({
            "SID": "s", "exp": 1, "amr": ["pwd", "mfa"], "o": {"g": ["z", "y"]}, "n": [2, 1]
        }));
        assert_eq!(
            stored,
            serde_json::json!({"amr": ["mfa", "pwd"], "o": {"g": ["y", "z"]}, "n": [2, 1]})
        );
    }

    // ─────────────── email-verification security gate (pure decision) ────────

    #[test]
    fn rule_keys_on_email_for_the_four_email_match_types() {
        // The email-* match types read `identity.email` and thus must be gated
        // on email_verified; claim_value and unknown types do not.
        for mt in ["email_exact", "email_domain", "email_glob", "email_regex"] {
            assert!(
                rule_keys_on_email(&make_rule(1, None, mt, "email", "x", 10)),
                "{mt} keys on email"
            );
        }
        assert!(!rule_keys_on_email(&make_rule(
            1,
            None,
            "claim_value",
            "department",
            "eng",
            10,
        )));
        // SECURITY: a claim_value rule keyed on the `email` claim reads the SAME
        // attacker-controllable value as the email_* types → it MUST be gated
        // (this was a bypass). Case-insensitive on the field name.
        assert!(rule_keys_on_email(&make_rule(
            1,
            None,
            "claim_value",
            "email",
            "a@corp.com",
            10
        )));
        assert!(rule_keys_on_email(&make_rule(
            1,
            None,
            "claim_value",
            "Email",
            "a@corp.com",
            10
        )));
        // Unknown match_type is NOT email-keyed (matches_rule already warns +
        // returns false for it; the gate shouldn't double-block it).
        assert!(!rule_keys_on_email(&make_rule(
            1, None, "bogus", "", "", 10
        )));
    }

    #[test]
    fn verified_email_keeps_all_rules() {
        // A verified email is trustworthy → every rule is eligible (the gate
        // is a no-op). Covers email + claim_value rules together.
        let rules = vec![
            make_rule(1, None, "email_domain", "email", "corp.com", 10),
            make_rule(2, None, "claim_value", "department", "eng", 20),
        ];
        let id = make_identity_with_verification("alice@corp.com", true, serde_json::json!({}));
        let kept = filter_rules_for_email_verification(&rules, &id);
        assert_eq!(kept.len(), 2, "verified email keeps all rules");
    }

    #[test]
    fn unverified_email_drops_email_rules_keeps_claim_rules() {
        // The security fix: an unverified email must NOT bootstrap a group via
        // an email-based rule (attacker registers admin@corp.com unverified on
        // a self-service IdP), but non-email rules (claim_value on a verified
        // token claim) are unaffected — their trust is independent of email.
        let rules = vec![
            make_rule(1, None, "email_domain", "email", "corp.com", 10),
            make_rule(2, None, "email_exact", "email", "admin@corp.com", 11),
            make_rule(3, None, "email_regex", "email", ".*@corp\\.com$", 12),
            make_rule(4, None, "email_glob", "email", "*@corp.com", 13),
            make_rule(5, None, "claim_value", "department", "eng", 20),
        ];
        let id = make_identity_with_verification(
            "admin@corp.com",
            false,
            serde_json::json!({"department": "eng"}),
        );
        let kept = filter_rules_for_email_verification(&rules, &id);
        // Only the claim_value rule survives; all four email-* rules are dropped.
        assert_eq!(
            kept.len(),
            1,
            "unverified email drops all email-based rules"
        );
        assert_eq!(kept[0].id, 5);
        assert_eq!(kept[0].match_type, "claim_value");
    }

    #[test]
    fn unverified_email_with_only_email_rules_maps_to_no_groups() {
        // End-to-end intent: an unverified identity whose only matching rules
        // are email-based gets NO groups (login still succeeds as a bare
        // identity — the gate is on mapping, not authentication).
        let rules = vec![make_rule(1, None, "email_domain", "email", "corp.com", 10)];
        let id = make_identity_with_verification("alice@corp.com", false, serde_json::json!({}));
        let gated = filter_rules_for_email_verification(&rules, &id);
        let groups = evaluate_mappings(&gated, &id, 1);
        assert!(
            groups.is_empty(),
            "unverified email with only email rules → no groups"
        );
    }

    #[test]
    fn test_email_domain_match() {
        let rules = vec![make_rule(
            1,
            None,
            "email_domain",
            "email",
            "company.com",
            10,
        )];
        let identity = make_identity("alice@company.com", serde_json::json!({}));
        let groups = evaluate_mappings(&rules, &identity, 1);
        assert_eq!(groups, vec![10]);
    }

    #[test]
    fn test_email_domain_no_match() {
        let rules = vec![make_rule(
            1,
            None,
            "email_domain",
            "email",
            "company.com",
            10,
        )];
        let identity = make_identity("alice@other.com", serde_json::json!({}));
        let groups = evaluate_mappings(&rules, &identity, 1);
        assert!(groups.is_empty());
    }

    #[test]
    fn test_email_exact_match() {
        let rules = vec![make_rule(
            1,
            None,
            "email_exact",
            "email",
            "admin@co.com",
            20,
        )];
        let identity = make_identity("admin@co.com", serde_json::json!({}));
        let groups = evaluate_mappings(&rules, &identity, 1);
        assert_eq!(groups, vec![20]);
    }

    #[test]
    fn test_email_exact_case_insensitive() {
        let rules = vec![make_rule(
            1,
            None,
            "email_exact",
            "email",
            "Admin@Co.Com",
            20,
        )];
        let identity = make_identity("admin@co.com", serde_json::json!({}));
        let groups = evaluate_mappings(&rules, &identity, 1);
        assert_eq!(groups, vec![20]);
    }

    #[test]
    fn test_email_regex_match() {
        let rules = vec![make_rule(
            1,
            None,
            "email_regex",
            "email",
            r"^.*@(eng|dev)\.company\.com$",
            30,
        )];
        let identity = make_identity("alice@eng.company.com", serde_json::json!({}));
        let groups = evaluate_mappings(&rules, &identity, 1);
        assert_eq!(groups, vec![30]);
    }

    #[test]
    fn test_claim_value_string() {
        let rules = vec![make_rule(1, None, "claim_value", "hd", "company.com", 40)];
        let identity = make_identity(
            "alice@company.com",
            serde_json::json!({"hd": "company.com"}),
        );
        let groups = evaluate_mappings(&rules, &identity, 1);
        assert_eq!(groups, vec![40]);
    }

    #[test]
    fn test_claim_value_array() {
        let rules = vec![make_rule(
            1,
            None,
            "claim_value",
            "groups",
            "engineering",
            50,
        )];
        let identity = make_identity(
            "alice@company.com",
            serde_json::json!({"groups": ["engineering", "frontend"]}),
        );
        let groups = evaluate_mappings(&rules, &identity, 1);
        assert_eq!(groups, vec![50]);
    }

    #[test]
    fn test_multiple_rules_union() {
        let rules = vec![
            make_rule(1, None, "email_domain", "email", "company.com", 10),
            make_rule(2, None, "email_exact", "email", "alice@company.com", 20),
        ];
        let identity = make_identity("alice@company.com", serde_json::json!({}));
        let groups = evaluate_mappings(&rules, &identity, 1);
        assert_eq!(groups, vec![10, 20]);
    }

    #[test]
    fn test_no_duplicate_groups() {
        let rules = vec![
            make_rule(1, None, "email_domain", "email", "company.com", 10),
            make_rule(2, None, "email_exact", "email", "alice@company.com", 10),
        ];
        let identity = make_identity("alice@company.com", serde_json::json!({}));
        let groups = evaluate_mappings(&rules, &identity, 1);
        assert_eq!(groups, vec![10]);
    }

    #[test]
    fn test_provider_scoping() {
        let rules = vec![
            make_rule(1, Some(100), "email_domain", "email", "company.com", 10),
            make_rule(2, Some(200), "email_domain", "email", "company.com", 20),
        ];
        let identity = make_identity("alice@company.com", serde_json::json!({}));

        // Only provider 100's rule matches
        let groups = evaluate_mappings(&rules, &identity, 100);
        assert_eq!(groups, vec![10]);

        // Only provider 200's rule matches
        let groups = evaluate_mappings(&rules, &identity, 200);
        assert_eq!(groups, vec![20]);
    }

    #[test]
    fn test_preview_email() {
        let rules = vec![
            make_rule(1, Some(100), "email_domain", "email", "company.com", 10),
            make_rule(2, None, "email_domain", "email", "company.com", 20),
        ];
        // Preview ignores provider scoping
        let groups = preview_email_mappings(&rules, "bob@company.com");
        assert_eq!(groups, vec![10, 20]);
    }

    // ── Corner case tests ──

    #[test]
    fn test_email_domain_subdomain_no_false_positive() {
        // "alice@notcompany.com" must NOT match domain "company.com"
        let rules = vec![make_rule(
            1,
            None,
            "email_domain",
            "email",
            "company.com",
            10,
        )];
        let identity = make_identity("alice@notcompany.com", serde_json::json!({}));
        let groups = evaluate_mappings(&rules, &identity, 1);
        assert!(
            groups.is_empty(),
            "notcompany.com should not match domain company.com"
        );
    }

    #[test]
    fn test_email_domain_case_insensitive() {
        let rules = vec![make_rule(
            1,
            None,
            "email_domain",
            "email",
            "COMPANY.COM",
            10,
        )];
        let identity = make_identity("alice@company.com", serde_json::json!({}));
        let groups = evaluate_mappings(&rules, &identity, 1);
        assert_eq!(groups, vec![10]);
    }

    #[test]
    fn test_email_exact_no_partial_match() {
        let rules = vec![make_rule(
            1,
            None,
            "email_exact",
            "email",
            "alice@company.com",
            10,
        )];
        // Suffix attack: "alice@company.com.evil.com"
        let identity = make_identity("alice@company.com.evil.com", serde_json::json!({}));
        let groups = evaluate_mappings(&rules, &identity, 1);
        assert!(groups.is_empty(), "Partial email match should not succeed");
    }

    #[test]
    fn test_email_regex_invalid_pattern_no_panic() {
        let rules = vec![make_rule(
            1,
            None,
            "email_regex",
            "email",
            "[invalid regex",
            10,
        )];
        let identity = make_identity("alice@company.com", serde_json::json!({}));
        // Should not panic, just returns no match
        let groups = evaluate_mappings(&rules, &identity, 1);
        assert!(groups.is_empty());
    }

    #[test]
    fn test_email_regex_anchored_correctly() {
        let rules = vec![make_rule(1, None, "email_regex", "email", r"admin@.*", 10)];
        let admin = make_identity("admin@co.com", serde_json::json!({}));
        let not_admin = make_identity("notadmin@co.com", serde_json::json!({}));
        assert_eq!(evaluate_mappings(&rules, &admin, 1), vec![10]);
        assert!(evaluate_mappings(&rules, &not_admin, 1).is_empty());
    }

    /// An `email_regex` pattern matches the whole address, each branch of an
    /// alternation too: a substring hit is no match.
    #[test]
    fn an_email_regex_matches_the_whole_address() {
        let matches = |pattern: &str, email: &str| {
            let rules = vec![make_rule(1, None, "email_regex", "email", pattern, 10)];
            !evaluate_mappings(&rules, &make_identity(email, serde_json::json!({})), 1).is_empty()
        };
        let evil = "evil@corp.com.attacker.io";
        assert!(!matches(r"@corp\.com", evil));
        assert!(!matches(r"@corp\.com", "alice@corp.com"));
        assert!(!matches(r"^.*@corp\.com", evil));
        assert!(matches(r".*@corp\.com", "alice@corp.com"));
        assert!(!matches(r".*@corp\.com", evil));
        assert!(matches(r"a@x\.com|b@y\.com", "b@y.com"));
        assert!(!matches(r"a@x\.com|b@y\.com", "xb@y.com.evil"));
        assert!(compile_email_regex("(((").is_err());
    }

    /// A pattern that only compiles once it is wrapped (`a)|(.*` becomes
    /// `^(?:a)|(.*)$`) is refused, and never matches at run time.
    #[test]
    fn a_pattern_that_closes_the_wrapper_is_refused_and_never_matches() {
        for pattern in ["a)|(.*", "x)|(.+", ".*)|(.*"] {
            assert!(compile_email_regex(pattern).is_err(), "{pattern}");
            let rules = vec![make_rule(1, None, "email_regex", "email", pattern, 10)];
            let who = make_identity("anyone@elsewhere.example", serde_json::json!({}));
            assert!(evaluate_mappings(&rules, &who, 1).is_empty(), "{pattern}");
        }
        assert!(compile_email_regex(r"a@x\.com|b@y\.com").is_ok());
    }

    #[test]
    fn whole_address_matching_changes_a_pattern_that_is_not_anchored_at_both_ends() {
        for same in [
            r"^a@x\.com$",
            r".*@x\.com.*",
            r"^a@x\.com.*",
            r"^.*@x\.com$",
            ".*",
        ] {
            assert!(!email_regex_behaviour_changed(same), "{same}");
        }
        for changed in [
            r"@x\.com",
            r"^a@x\.com",
            r"a@x\.com$",
            r".*@x\.com",
            r"a@x\.com.*",
            r"a@x\.com\$",
            "corp",
        ] {
            assert!(email_regex_behaviour_changed(changed), "{changed}");
        }
    }

    #[test]
    fn one_warning_names_each_rule_whose_behaviour_changed() {
        let log = crate::test_log_capture::capture("warn");
        let rules = vec![
            make_rule(7, None, "email_regex", "email", r"@x\.com", 10),
            make_rule(8, None, "email_regex", "email", r"^.*@x\.com$", 10),
            make_rule(9, None, "email_domain", "email", "x.com", 10),
            make_rule(11, Some(2), "email_regex", "email", "corp", 12),
        ];
        warn_stored_rules(&rules);
        let text = log.text();
        assert_eq!(text.matches("email_regex").count(), 2, "{text}");
        assert!(
            text.contains("rule 7") && text.contains("rule 11"),
            "{text}"
        );
        assert!(
            !text.contains("rule 8") && !text.contains("rule 9"),
            "{text}"
        );
    }

    #[test]
    fn test_claim_value_missing_field() {
        let rules = vec![make_rule(
            1,
            None,
            "claim_value",
            "department",
            "engineering",
            10,
        )];
        // Claims have no "department" key
        let identity = make_identity("alice@co.com", serde_json::json!({"email": "alice@co.com"}));
        let groups = evaluate_mappings(&rules, &identity, 1);
        assert!(groups.is_empty());
    }

    #[test]
    fn test_claim_value_nested_not_matched() {
        // Nested objects are not string/array, so should not match
        let rules = vec![make_rule(1, None, "claim_value", "org", "Acme", 10)];
        let identity = make_identity("a@co.com", serde_json::json!({"org": {"name": "Acme"}}));
        let groups = evaluate_mappings(&rules, &identity, 1);
        assert!(
            groups.is_empty(),
            "Nested object should not match as string"
        );
    }

    #[test]
    fn test_no_email_in_identity() {
        let identity = ExternalIdentityInfo {
            subject: "sub-123".into(),
            email: None,
            email_verified: false,
            name: None,
            groups: vec![],
            raw_claims: serde_json::json!({}),
        };
        let rules = vec![
            make_rule(1, None, "email_domain", "email", "company.com", 10),
            make_rule(2, None, "email_exact", "email", "alice@co.com", 20),
            make_rule(3, None, "email_regex", "email", ".*", 30),
        ];
        let groups = evaluate_mappings(&rules, &identity, 1);
        assert!(groups.is_empty(), "No email should match no email rules");
    }

    #[test]
    fn test_empty_rules_returns_empty() {
        let identity = make_identity("alice@co.com", serde_json::json!({}));
        let groups = evaluate_mappings(&[], &identity, 1);
        assert!(groups.is_empty());
    }

    // ── email_glob tests ──

    #[test]
    fn test_email_glob_star_at_domain() {
        let rules = vec![make_rule(1, None, "email_glob", "email", "*@acme.com", 10)];
        assert_eq!(
            evaluate_mappings(
                &rules,
                &make_identity("alice@acme.com", serde_json::json!({})),
                1
            ),
            vec![10]
        );
        assert_eq!(
            evaluate_mappings(
                &rules,
                &make_identity("bob@acme.com", serde_json::json!({})),
                1
            ),
            vec![10]
        );
        assert!(evaluate_mappings(
            &rules,
            &make_identity("alice@other.com", serde_json::json!({})),
            1
        )
        .is_empty());
    }

    #[test]
    fn test_email_glob_subdomain_wildcard() {
        let rules = vec![make_rule(
            1,
            None,
            "email_glob",
            "email",
            "*.engineering@acme.com",
            10,
        )];
        assert_eq!(
            evaluate_mappings(
                &rules,
                &make_identity("alice.engineering@acme.com", serde_json::json!({})),
                1,
            ),
            vec![10]
        );
        assert!(evaluate_mappings(
            &rules,
            &make_identity("alice.sales@acme.com", serde_json::json!({})),
            1,
        )
        .is_empty());
    }

    #[test]
    fn test_email_glob_case_insensitive() {
        let rules = vec![make_rule(1, None, "email_glob", "email", "*@ACME.COM", 10)];
        assert_eq!(
            evaluate_mappings(
                &rules,
                &make_identity("Alice@acme.com", serde_json::json!({})),
                1
            ),
            vec![10]
        );
    }

    #[test]
    fn test_email_glob_exact_match_no_star() {
        let rules = vec![make_rule(
            1,
            None,
            "email_glob",
            "email",
            "alice@acme.com",
            10,
        )];
        assert_eq!(
            evaluate_mappings(
                &rules,
                &make_identity("alice@acme.com", serde_json::json!({})),
                1
            ),
            vec![10]
        );
        assert!(evaluate_mappings(
            &rules,
            &make_identity("bob@acme.com", serde_json::json!({})),
            1,
        )
        .is_empty());
    }

    #[test]
    fn test_unknown_match_type_skipped() {
        let rules = vec![
            make_rule(1, None, "magic_match", "email", "anything", 10),
            make_rule(2, None, "email_domain", "email", "company.com", 20),
        ];
        let identity = make_identity("alice@company.com", serde_json::json!({}));
        let groups = evaluate_mappings(&rules, &identity, 1);
        // "magic_match" skipped, domain rule still evaluates
        assert_eq!(groups, vec![20]);
    }
}
