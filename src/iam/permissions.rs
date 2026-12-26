// SPDX-License-Identifier: BUSL-1.1

//! Permission evaluation: pure functions with no I/O, no framework dependencies.
//!
//! The public API is via `AuthenticatedUser::can()` / `can_see_bucket()` / `is_admin()`.
//! These functions are the implementation details.
//!
//! Two evaluation paths:
//! - Legacy: hand-rolled two-pass allow/deny on simple {actions, resources, effect}
//! - IAM: delegates to `iam-rs` crate for full AWS IAM policy evaluation with conditions

use iam_rs::{
    Arn, Context, Decision, IAMAction, IAMEffect, IAMPolicy, IAMRequest, IAMResource, IAMStatement,
    PolicyEvaluator, Principal, PrincipalId,
};

use super::types::{Permission, S3Action};

/// Valid action verbs for permissions.
const VALID_ACTIONS: &[&str] = &["read", "write", "delete", "list", "admin", "*"];
/// IAM identity template variables, namespaced under `iam:`. The `iam:` prefix
/// is mandatory and disambiguates these REQUEST-TIME substitutions from the
/// `${env:NAME}` LOAD-TIME config expansion (see `config::expand_env_vars`):
/// every `${ns:name}` declares its namespace, and a bare `${...}` is a literal.
const ALLOWED_TEMPLATE_VARIABLES: &[&str] = &["iam:username", "iam:access_key_id"];

fn validate_template_vars(value: &str) -> Result<(), String> {
    let mut rest = value;
    while let Some(start) = rest.find("${") {
        let after_start = &rest[start + 2..];
        let Some(end) = after_start.find('}') else {
            return Err(format!("unterminated template variable in '{}'", value));
        };
        let name = &after_start[..end];
        // Only `iam:`-prefixed names are IAM template variables. A bare `${...}`
        // (no recognised namespace) is rejected so a typo or a stale pre-`iam:`
        // `${username}` policy fails loudly rather than silently never matching.
        if !ALLOWED_TEMPLATE_VARIABLES.contains(&name) {
            return Err(format!(
                "unknown template variable '${{{}}}' in '{}' (allowed: ${{iam:username}}, ${{iam:access_key_id}})",
                name, value
            ));
        }
        rest = &after_start[end + 1..];
    }
    Ok(())
}

fn validate_condition_templates(value: &serde_json::Value) -> Result<(), String> {
    match value {
        serde_json::Value::String(s) => validate_template_vars(s),
        serde_json::Value::Array(items) => {
            for item in items {
                validate_condition_templates(item)?;
            }
            Ok(())
        }
        serde_json::Value::Object(map) => {
            for value in map.values() {
                validate_condition_templates(value)?;
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

/// Substitute an identity value into a policy pattern.
///
/// Authorization compares policies against the DECODED key (the resource s3s
/// serves), so the value goes in verbatim: `dana@corp.com` must match the key
/// `home/dana@corp.com/…`.
///
/// A value holding a character that changes what the pattern means — `/` (a
/// path level), `*` and `?` (globs), `$`, `{`, `}` (policy variables) or `%`
/// — cannot be inserted safely: iam-rs has no escape syntax, so an escaped
/// form could never match a real key, and a templated Deny would silently
/// stop denying. Such a value is an ERROR; the index then gives the user no
/// permissions at all (fail closed).
fn encode_template_value(value: &str) -> Result<&str, String> {
    // A whole value of `.`/`..` (or nothing) is a path segment of its own:
    // `home/${iam:username}/*` would become `home/./*` — every user's home on
    // a path-resolving backend.
    if matches!(value, "" | "." | "..") {
        return Err(format!(
            "identity value {value:?} is a path segment, which a policy template cannot hold"
        ));
    }
    match value
        .chars()
        .find(|c| matches!(c, '/' | '*' | '?' | '$' | '{' | '}' | '%'))
    {
        Some(c) => Err(format!(
            "identity value {value:?} contains {c:?}, which a policy template cannot hold"
        )),
        None => Ok(value),
    }
}

fn expand_template_value(
    value: &str,
    username: &str,
    access_key_id: &str,
) -> Result<String, String> {
    validate_template_vars(value)?;
    let mut out = value.to_string();
    if out.contains("${iam:username}") {
        out = out.replace("${iam:username}", encode_template_value(username)?);
    }
    if out.contains("${iam:access_key_id}") {
        out = out.replace(
            "${iam:access_key_id}",
            encode_template_value(access_key_id)?,
        );
    }
    Ok(out)
}

fn expand_condition_templates(
    value: serde_json::Value,
    username: &str,
    access_key_id: &str,
) -> Result<serde_json::Value, String> {
    match value {
        serde_json::Value::String(s) => Ok(serde_json::Value::String(expand_template_value(
            &s,
            username,
            access_key_id,
        )?)),
        serde_json::Value::Array(items) => items
            .into_iter()
            .map(|item| expand_condition_templates(item, username, access_key_id))
            .collect::<Result<Vec<_>, _>>()
            .map(serde_json::Value::Array),
        serde_json::Value::Object(map) => {
            let mut out = serde_json::Map::with_capacity(map.len());
            for (key, value) in map {
                out.insert(
                    key,
                    expand_condition_templates(value, username, access_key_id)?,
                );
            }
            Ok(serde_json::Value::Object(out))
        }
        other => Ok(other),
    }
}

/// Expand identity templates in effective permissions for one authenticated user.
///
/// Stored DB/YAML permissions remain raw templates. At index-build time,
/// `${iam:username}` and `${iam:access_key_id}` are substituted with the
/// identity values verbatim. A value that holds a pattern metacharacter is an
/// error (see `encode_template_value`), so user-controlled names cannot
/// inject `/` or `*`, and cannot defeat a templated Deny either.
pub fn expand_permission_templates(
    permissions: &[Permission],
    username: &str,
    access_key_id: &str,
) -> Result<Vec<Permission>, String> {
    permissions
        .iter()
        .map(|perm| {
            let mut expanded = perm.clone();
            expanded.resources = perm
                .resources
                .iter()
                .map(|res| expand_template_value(res, username, access_key_id))
                .collect::<Result<Vec<_>, _>>()?;
            expanded.conditions = perm
                .conditions
                .clone()
                .map(|conditions| expand_condition_templates(conditions, username, access_key_id))
                .transpose()?;
            Ok(expanded)
        })
        .collect()
}

// === IAM-RS Integration ===

/// Map a simple action verb to an AWS IAM S3 action string.
fn action_to_iam(action: &str) -> String {
    match action {
        "read" => "s3:GetObject".to_string(),
        "write" => "s3:PutObject".to_string(),
        "delete" => "s3:DeleteObject".to_string(),
        "list" => "s3:ListBucket".to_string(),
        "admin" => "s3:CreateBucket".to_string(),
        "*" => "s3:*".to_string(),
        other => format!("s3:{}", other),
    }
}

/// Map a simple resource pattern to an S3 ARN string.
fn resource_to_arn(resource: &str) -> String {
    if resource == "*" {
        "*".to_string()
    } else {
        format!("arn:aws:s3:::{}", resource)
    }
}

/// Put `aws:SourceIp` into a policy context so IP-scoped conditions fire. With
/// no IP the key stays absent (a positive operator is false, a negated one true).
pub fn insert_source_ip(context: &mut iam_rs::Context, ip: Option<std::net::IpAddr>) {
    if let Some(ip) = ip {
        context.insert(
            "aws:SourceIp".to_string(),
            iam_rs::ContextValue::String(ip.to_string()),
        );
    }
}

/// Convert a `Permission` to an `IAMPolicy` for iam-rs evaluation.
pub fn permission_to_iam_policy(perm: &Permission) -> IAMPolicy {
    let effect = if perm.effect == "Deny" {
        IAMEffect::Deny
    } else {
        IAMEffect::Allow
    };

    let actions: Vec<String> = perm.actions.iter().map(|a| action_to_iam(a)).collect();
    let resources: Vec<String> = perm.resources.iter().map(|r| resource_to_arn(r)).collect();

    let mut stmt = IAMStatement::new(effect)
        .with_action(IAMAction::Multiple(actions))
        .with_resource(IAMResource::Multiple(resources));

    // Conditions go through THE rule (`parse_conditions`), as at save time.
    // Stored data that slipped past validation (an older peer, a legacy row)
    // is contained, never evaluated as written: an Allow grants nothing, and
    // a Deny applies without its condition (fail closed). A condition iam-rs
    // cannot evaluate errs every request it reaches, which denied the
    // user's OTHER grants too (review B5).
    if let Some(ref cond_json) = perm.conditions {
        match parse_conditions(&effect, cond_json) {
            Ok(cb) => {
                for (operator, key_values) in &cb.conditions {
                    for (key, value) in key_values {
                        stmt = stmt.with_condition_struct(iam_rs::Condition::new(
                            operator.clone(),
                            key.clone(),
                            value.clone(),
                        ));
                    }
                }
            }
            // `contained_condition` names the owner of the rule in the index build's warning.
            Err(_) if effect == IAMEffect::Allow => return IAMPolicy::new(),
            Err(_) => {}
        }
    }

    IAMPolicy::new().add_statement(stmt)
}

/// Why the proxy contains this stored permission (see
/// [`permission_to_iam_policy`]), or `None` when it is evaluated as written.
pub fn contained_condition(perm: &Permission) -> Option<String> {
    let effect = if perm.effect == "Deny" {
        IAMEffect::Deny
    } else {
        IAMEffect::Allow
    };
    let found = parse_conditions(&effect, perm.conditions.as_ref()?).err()?;
    Some(format!(
        "condition {found} — the rule is contained ({})",
        match effect {
            IAMEffect::Allow => "it grants nothing",
            IAMEffect::Deny => "it applies without its condition",
        }
    ))
}

/// The value type of a request context key the proxy sets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum KeyType {
    Ip,
    Text,
    Number,
}

/// THE request context keys the proxy sets (iam/middleware.rs and
/// `insert_source_ip`), with their value types. A condition on another key
/// is refused ([`parse_conditions`]).
pub(crate) const PROXY_CONTEXT_KEYS: &[(&str, KeyType)] = &[
    ("aws:SourceIp", KeyType::Ip),
    ("s3:prefix", KeyType::Text),
    ("s3:delimiter", KeyType::Text),
    ("s3:max-keys", KeyType::Number),
];

/// The context keys that only a LIST request carries (iam/middleware.rs).
pub(crate) const LIST_ONLY_KEYS: &[&str] = &["s3:prefix", "s3:delimiter", "s3:max-keys"];

/// THE option-B rule: does this condition make an Allow grant every request
/// that is not a LIST? iam-rs 0.15 reads a negated operator (its own
/// `is_negated_operator`, `IfExists` forms included) as true for a request
/// without the key, and only a LIST has these keys. The set-qualified
/// negated forms (`ForAnyValue:`/`ForAllValues:`) are false without the key,
/// so they stay valid, as does a Deny (the `StringNotLike s3:prefix` recipe).
/// Key names compare without case, as iam-rs looks them up.
pub(crate) fn negated_list_key_in_allow(
    effect: &IAMEffect,
    op: &iam_rs::IAMOperator,
    key: &str,
) -> bool {
    *effect == IAMEffect::Allow
        && op.is_negated_operator()
        && !op.is_multivalued_operator()
        && LIST_ONLY_KEYS.iter().any(|k| k.eq_ignore_ascii_case(key))
}

/// THE rule for a permission's condition block (review B5): parse it, and
/// refuse what iam-rs cannot evaluate as meant. Save-time validation
/// refuses on `Err`; the policy build contains it. Checks, in order:
/// - a key the proxy does not set (`PROXY_CONTEXT_KEYS`; a misspelled key);
/// - an empty value list (never matches; a Deny with it never fires);
/// - a negated operator on a LIST-only key in an Allow
///   ([`negated_list_key_in_allow`]);
/// - a negated operator with several values, set-qualified ones too
///   (iam-rs before 0.15 read "misses one"; stored rules stay contained);
/// - a positive `ForAllValues:` operator (AWS: true with no request value,
///   and the proxy sets no multivalued key);
/// - a `${…}` template in an operator that does not compare text;
/// - each value, asked of iam-rs itself in a one-condition statement with
///   an empty context (iam-rs type-checks a value before the key lookup, so
///   an error here errs every request);
/// - the operator family against the type of a key the proxy sets.
pub(crate) fn parse_conditions(
    effect: &IAMEffect,
    c: &serde_json::Value,
) -> Result<iam_rs::ConditionBlock, String> {
    let block = serde_json::from_value::<iam_rs::ConditionBlock>(c.clone())
        .map_err(|e| format!("could not be parsed: {e}"))?;
    for (op, entries) in &block.conditions {
        for (key, value) in entries {
            let Some(&(_, ty)) = PROXY_CONTEXT_KEYS
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case(key))
            else {
                return Err(format!(
                    "`{op}` on {key}: the proxy does not set the key {key}, so the condition \
                     never sees a value: use one of {}",
                    PROXY_CONTEXT_KEYS
                        .iter()
                        .map(|(k, _)| *k)
                        .collect::<Vec<_>>()
                        .join(", ")
                ));
            };
            let list = match value {
                iam_rs::ConditionValue::StringList(v) => Some(v),
                _ => None,
            };
            if list.is_some_and(|v| v.is_empty()) {
                return Err(format!("`{op}` on {key} has no value"));
            }
            if negated_list_key_in_allow(effect, op, key) {
                return Err(format!(
                    "`{op}` on {key} in an Allow rule is also true for every request that is \
                     not a LIST (only a LIST request has {key}), so the rule would allow \
                     reads, writes and deletes too: write a positive condition (for example \
                     `StringLike` with the prefixes to allow), or put the negated condition \
                     in a Deny rule"
                ));
            }
            if op.to_string().starts_with("ForAllValues:") && !op.is_negated_operator() {
                return Err(format!(
                    "`{op}` on {key} is true for every request without the key (AWS), and the \
                     proxy sets no multivalued key: use the operator without `ForAllValues:`"
                ));
            }
            if op.is_negated_operator() && list.is_some_and(|v| v.len() > 1) {
                return Err(format!(
                    "`{op}` on {key} has several values, which is not supported: use one \
                     value, or the positive operator with the list on the opposite rule \
                     (a Deny with `StringLike [..]` in place of an Allow with \
                     `StringNotLike [..]`; an Allow with `IpAddress [..]` in place of a Deny \
                     with `NotIpAddress [..]`)"
                ));
            }
            let texts = |v: &iam_rs::ConditionValue| -> Vec<String> {
                match v {
                    iam_rs::ConditionValue::String(s) => vec![s.clone()],
                    iam_rs::ConditionValue::StringList(v) => v.clone(),
                    _ => Vec::new(),
                }
            };
            let templated = texts(value).iter().any(|t| t.contains("${"));
            if templated && !(op.is_string_operator() || op.is_arn_operator()) {
                return Err(format!(
                    "`{op}` on {key}: a `${{…}}` variable works only in a String or Arn \
                     operator"
                ));
            }
            probe_condition_value(op, key, value, templated)?;
            {
                let fits = if op.is_numeric_operator() {
                    ty == KeyType::Number
                } else if op.is_date_operator() {
                    false
                } else if op.is_ip_operator() {
                    ty == KeyType::Ip
                } else if op.is_string_operator() || op.is_arn_operator() {
                    // iam-rs 0.15 reads a negated text operator on a number as true.
                    ty != KeyType::Number
                } else {
                    true
                };
                if !fits {
                    return Err(format!(
                        "`{op}` cannot compare {key}, which holds {}",
                        match ty {
                            KeyType::Ip => "an IP address",
                            KeyType::Text => "text",
                            KeyType::Number => "a number",
                        }
                    ));
                }
            }
        }
    }
    Ok(block)
}

/// Ask iam-rs whether it can read `value` for `op`, each value of a list
/// alone. iam-rs reads a list one value at a time and stops at the first
/// that matches, so a probe of the whole list read only the values before
/// the first match: `BoolIfExists` on `aws:SourceIp` with
/// `["true", "10.0.0.0/8"]` matches the empty context at `"true"`, passed,
/// and erred on every request that carries a source IP.
fn probe_condition_value(
    op: &iam_rs::IAMOperator,
    key: &str,
    value: &iam_rs::ConditionValue,
    templated: bool,
) -> Result<(), String> {
    match value {
        iam_rs::ConditionValue::StringList(values) => values.iter().try_for_each(|one| {
            probe_one_condition_value(
                op,
                key,
                &iam_rs::ConditionValue::String(one.clone()),
                templated && one.contains("${"),
            )
        }),
        one => probe_one_condition_value(op, key, one, templated),
    }
}

/// [`probe_condition_value`] of one value: one Allow statement with only
/// this condition, evaluated against an empty context.
fn probe_one_condition_value(
    op: &iam_rs::IAMOperator,
    key: &str,
    value: &iam_rs::ConditionValue,
    templated: bool,
) -> Result<(), String> {
    // A `${iam:…}` template is substituted at index build; give iam-rs a
    // plain stand-in so its own variable syntax does not trip on it.
    let value = if templated {
        match value {
            iam_rs::ConditionValue::String(_) => iam_rs::ConditionValue::String("x".into()),
            iam_rs::ConditionValue::StringList(v) => {
                iam_rs::ConditionValue::StringList(vec!["x".into(); v.len()])
            }
            other => other.clone(),
        }
    } else {
        value.clone()
    };
    let stmt = IAMStatement::new(IAMEffect::Allow)
        .with_action(IAMAction::Multiple(vec!["s3:*".into()]))
        .with_resource(IAMResource::Multiple(vec!["arn:aws:s3:::*".into()]))
        .with_condition_struct(iam_rs::Condition::new(op.clone(), key.to_string(), value));
    let policy = IAMPolicy::new().add_statement(stmt);
    let Some((request, evaluator, _)) =
        build_iam_evaluator(&[policy], S3Action::Read, "probe", "probe", &Context::new())
    else {
        return Err(format!("`{op}` on {key} could not be checked"));
    };
    evaluator
        .evaluate(&request)
        .map(|_| ())
        .map_err(|e| format!("`{op}` on {key}: {e}"))
}

/// Build the S3 resource ARN string from bucket and key.
fn build_resource_arn(bucket: &str, key: &str) -> String {
    if key.is_empty() {
        format!("arn:aws:s3:::{}", bucket)
    } else {
        format!("arn:aws:s3:::{}/{}", bucket, key)
    }
}

/// Build an IAM request and evaluator from common parameters.
/// Returns `None` if the ARN cannot be parsed (caller decides fail-open vs fail-closed).
fn build_iam_evaluator(
    policies: &[IAMPolicy],
    action: S3Action,
    bucket: &str,
    key: &str,
    context: &Context,
) -> Option<(IAMRequest, PolicyEvaluator, String)> {
    let resource_str = build_resource_arn(bucket, key);
    let resource = Arn::parse(&resource_str).ok()?;
    let request = IAMRequest::new_with_context(
        Principal::Aws(PrincipalId::String("000000000000".into())),
        action.to_iam_action(),
        resource,
        context.clone(),
    );
    let evaluator = PolicyEvaluator::with_policies(policies.to_vec());
    Some((request, evaluator, resource_str))
}

/// The request resource ARN text after `arn:aws:s3:::`.
fn request_resource(bucket: &str, key: &str) -> String {
    if key.is_empty() {
        bucket.to_string()
    } else {
        format!("{bucket}/{key}")
    }
}

/// Does an Allow on `bucket/*` cover a bucket-level request (`key` empty)
/// for `action`? Yes for every action but Admin: LIST, batch delete
/// (`POST ?delete`) and form POST are bucket-level requests that a
/// `bucket/*` user must make. CreateBucket and DeleteBucket (Admin) need
/// the bucket itself, or `*`, in the resources.
fn bucket_glob_covers_bucket(action: S3Action) -> bool {
    action != S3Action::Admin
}

/// THE allow rule over one policy evaluator (`eval`: resource text after
/// `arn:aws:s3:::` → iam-rs decision). An error fails closed. A
/// bucket-level request that no rule matched is asked again as `bucket/`
/// when [`bucket_glob_covers_bucket`], so `bucket/*` can match it; an
/// explicit Deny on the bucket itself is final.
fn allowed_by(
    eval: impl Fn(&str) -> Result<Decision, iam_rs::EvaluationError>,
    action: S3Action,
    bucket: &str,
    key: &str,
) -> bool {
    let resource = request_resource(bucket, key);
    match eval(&resource) {
        Ok(Decision::Allow) => true,
        Ok(Decision::Deny) => false,
        Ok(Decision::NotApplicable) => {
            key.is_empty()
                && bucket_glob_covers_bucket(action)
                && matches!(eval(&format!("{bucket}/")), Ok(Decision::Allow))
        }
        Err(e) => {
            tracing::warn!(
                "IAM policy evaluation error: {} (action={}, resource=arn:aws:s3:::{})",
                e,
                action.to_iam_action(),
                resource
            );
            false // fail closed
        }
    }
}

/// THE explicit-deny rule over one policy evaluator. An evaluation error (a
/// condition value iam-rs cannot read) fails closed, as [`allowed_by`]
/// does: "not denied" would show the keys a Deny hides in a LIST filter.
fn denied_by(
    eval: impl Fn(&str) -> Result<Decision, iam_rs::EvaluationError>,
    bucket: &str,
    key: &str,
) -> bool {
    !matches!(eval(&request_resource(bucket, key)), Ok(d) if d != Decision::Deny)
}

/// iam-rs itself over `policies`: the reference that the compiled
/// evaluator must equal (differential test), and the evaluator of one-off
/// policies that are not a principal's (the admin-condition check).
fn iam_rs_eval<'a>(
    policies: &[IAMPolicy],
    action: S3Action,
    context: &'a Context,
) -> impl Fn(&str) -> Result<Decision, iam_rs::EvaluationError> + 'a {
    let evaluator = PolicyEvaluator::with_policies(policies.to_vec());
    move |resource| {
        evaluator
            .evaluate(&super::compiled::iam_request(action, resource, context))
            .map(|r| r.decision)
    }
}

/// Evaluate permissions using the iam-rs policy engine.
/// Supports conditions (s3:prefix, aws:SourceIp, etc.) via the context parameter.
pub(crate) fn evaluate_iam(
    policies: &[IAMPolicy],
    action: S3Action,
    bucket: &str,
    key: &str,
    context: &Context,
) -> bool {
    allowed_by(iam_rs_eval(policies, action, context), action, bucket, key)
}

/// [`evaluate_iam`] through a principal's compiled policy: the request path.
pub(crate) fn evaluate_compiled(
    policy: &super::compiled::CompiledPolicy,
    action: S3Action,
    bucket: &str,
    key: &str,
    context: &Context,
) -> bool {
    allowed_by(
        |resource| policy.evaluate(action, resource, context),
        action,
        bucket,
        key,
    )
}

/// Check if an explicit Deny rule matches (iam-rs path).
/// Returns true if the decision is Deny (not NotApplicable).
#[cfg(test)]
pub(crate) fn is_explicitly_denied_iam(
    policies: &[IAMPolicy],
    action: S3Action,
    bucket: &str,
    key: &str,
    context: &Context,
) -> bool {
    denied_by(iam_rs_eval(policies, action, context), bucket, key)
}

/// The explicit-deny check of `is_explicitly_denied_iam`, through a
/// principal's compiled policy: the request path.
pub(crate) fn is_explicitly_denied_compiled(
    policy: &super::compiled::CompiledPolicy,
    action: S3Action,
    bucket: &str,
    key: &str,
    context: &Context,
) -> bool {
    denied_by(
        |resource| policy.evaluate(action, resource, context),
        bucket,
        key,
    )
}

/// Check if any Deny rule matches in legacy permissions (no conditions).
pub(crate) fn has_matching_deny(
    permissions: &[Permission],
    action: S3Action,
    bucket: &str,
    key: &str,
) -> bool {
    let action_str = action.as_str();
    permissions.iter().any(|perm| {
        perm.effect == "Deny" && matches_action_and_resource(perm, action_str, bucket, key)
    })
}

/// Maximum number of permission rules per user or group.
const MAX_PERMISSION_RULES: usize = 100;

/// Normalize permissions in place: fix effect casing.
pub fn normalize_permissions(permissions: &mut [Permission]) {
    for perm in permissions.iter_mut() {
        let lower = perm.effect.to_lowercase();
        perm.effect = match lower.as_str() {
            "allow" => "Allow".to_string(),
            "deny" => "Deny".to_string(),
            _ => perm.effect.clone(), // leave invalid for validate to catch
        };
    }
}

/// Validate and normalize a list of permissions, returning an error message if any are invalid.
///
/// Normalization:
/// - Effect is case-insensitive ("allow" → "Allow", "DENY" → "Deny")
///
/// Checks:
/// - Effect must be "Allow" or "Deny" (case-insensitive)
/// - Actions must be valid verbs (read, write, delete, list, admin, *)
/// - Actions list must not be empty
/// - Resources must not be empty
/// - Resource patterns: only trailing `*` is supported (no mid-pattern wildcards)
/// - Resource must not contain control characters (a space is a valid key character)
/// - `${iam:username}` and `${iam:access_key_id}` may appear in resources or string condition values
/// - Maximum 100 rules per user/group
pub fn validate_permissions(permissions: &[Permission]) -> Result<(), String> {
    validate_permissions_with(permissions, ConditionPolicy::Refuse).map(|_| ())
}

/// What a validation does with a condition the proxy cannot evaluate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConditionPolicy {
    /// An error: every attended save (admin API, config apply, lint).
    Refuse,
    /// A warning, and the policy build contains the rule (an Allow grants
    /// nothing; a Deny applies without its condition): the boot and the
    /// restore, which must not stop or lose a user over a rule that an
    /// older release accepted (review A13).
    Contain,
}

/// [`validate_permissions`] under a condition policy. Statement defects
/// (effect, actions, resources, templates, count) are errors under both;
/// the `Ok` warnings name each contained condition.
pub fn validate_permissions_with(
    permissions: &[Permission],
    policy: ConditionPolicy,
) -> Result<Vec<String>, String> {
    let mut contained = Vec::new();
    if permissions.len() > MAX_PERMISSION_RULES {
        return Err(format!(
            "too many permission rules ({}, max {})",
            permissions.len(),
            MAX_PERMISSION_RULES
        ));
    }

    for (i, perm) in permissions.iter().enumerate() {
        let ctx = format!("rule {}", i + 1);

        // Effect (case-insensitive)
        let effect_lower = perm.effect.to_lowercase();
        if effect_lower != "allow" && effect_lower != "deny" {
            return Err(format!(
                "{}: effect must be 'Allow' or 'Deny', got '{}'",
                ctx, perm.effect
            ));
        }

        // Actions
        if perm.actions.is_empty() {
            return Err(format!("{}: actions must not be empty", ctx));
        }
        for action in &perm.actions {
            if !VALID_ACTIONS.contains(&action.as_str()) {
                return Err(format!(
                    "{}: invalid action '{}' (valid: {})",
                    ctx,
                    action,
                    VALID_ACTIONS.join(", ")
                ));
            }
        }

        // Resources
        if perm.resources.is_empty() {
            return Err(format!("{}: resources must not be empty", ctx));
        }
        for res in &perm.resources {
            if res.is_empty() {
                return Err(format!("{}: resource pattern must not be empty", ctx));
            }
            // An S3 key may hold a space or any other printable character, so
            // `bkt/my docs/*` must be expressible. Control characters (tab,
            // newline, NUL) stay refused: they cannot be typed or matched safely.
            // So does any other whitespace (U+00A0 from a rich-text paste):
            // it looks like a space and would never match a real key.
            if res
                .chars()
                .any(|c| c.is_control() || (c.is_whitespace() && c != ' '))
            {
                return Err(format!(
                    "{}: resource '{}' contains control characters or whitespace other than a space",
                    ctx,
                    res.escape_debug()
                ));
            }
            validate_template_vars(res).map_err(|e| format!("{}: resource {}", ctx, e))?;
            // Only trailing * is valid. Check for * anywhere except the last character.
            if let Some(pos) = res.find('*') {
                if pos != res.len() - 1 {
                    return Err(format!(
                        "{}: resource '{}' has '*' in an invalid position — only trailing '*' is supported (e.g. 'bucket/*', 'bucket/prefix/*')",
                        ctx, res
                    ));
                }
            }
        }

        if let Some(conditions) = &perm.conditions {
            validate_condition_templates(conditions)
                .map_err(|e| format!("{}: condition {}", ctx, e))?;
            // Reject conditions that iam-rs can't parse at config time (fail closed).
            // Otherwise a malformed condition would only surface at runtime in
            // `permission_to_iam_policy`, where a Deny with an unparseable condition
            // would otherwise be tempted to broaden into an unconditional Deny.
            // Catching it here keeps the condition's intent: an un-evaluatable
            // condition is a configuration error, not a silent scope change.
            let effect = if effect_lower == "deny" {
                IAMEffect::Deny
            } else {
                IAMEffect::Allow
            };
            if let Err(e) = parse_conditions(&effect, conditions) {
                let finding = format!("{}: condition {}", ctx, e);
                match policy {
                    ConditionPolicy::Refuse => return Err(finding),
                    ConditionPolicy::Contain => contained.push(finding),
                }
            }
        }
    }
    Ok(contained)
}

/// Check if a user's permissions allow the given action on the given resource.
/// Two-pass evaluation: explicit Deny overrides Allow. No match = implicit deny.
pub(crate) fn evaluate(
    permissions: &[Permission],
    action: S3Action,
    bucket: &str,
    key: &str,
) -> bool {
    let action_str = action.as_str();

    // Pass 1: Any explicit Deny? Reject immediately.
    for perm in permissions {
        if perm.effect == "Deny" && matches_action_and_resource(perm, action_str, bucket, key) {
            return false;
        }
    }

    // Pass 2: Any Allow? Permit. The bucket-level match of `bucket/*`
    // follows the same rule as the iam-rs path.
    for perm in permissions {
        if perm.effect != "Allow" || !matches_action_and_resource(perm, action_str, bucket, key) {
            continue;
        }
        let bucket_glob_only = key.is_empty()
            && perm
                .resources
                .iter()
                .all(|p| !matches_resource(p, bucket) || p.strip_suffix("/*") == Some(bucket));
        if !bucket_glob_only || bucket_glob_covers_bucket(action) {
            return true;
        }
    }

    false // implicit deny
}

/// Check if a permission set has ANY Allow rule that touches the given bucket.
/// Used to filter ListBuckets — a user with "my-bucket/prefix/*" should see "my-bucket".
/// Ignores Deny rules for visibility (deny only blocks actions, not bucket discovery).
pub(crate) fn has_any_on_bucket(permissions: &[Permission], bucket: &str) -> bool {
    for perm in permissions {
        if perm.effect != "Allow" {
            continue;
        }
        for res in &perm.resources {
            if res == "*" {
                return true;
            }
            if res == bucket || res.starts_with(&format!("{}/", bucket)) {
                return true;
            }
        }
    }
    false
}

/// Check if the user has an Allow that grants *unrestricted* access to the
/// full bucket OR to the exact requested prefix — i.e. the listed resource
/// space is fully covered. Used by the authorization middleware to decide
/// between `ListScope::Unrestricted` and `ListScope::Filtered`:
///
/// - Returns `true` when at least one Allow covers `bucket` / `bucket/*`
///   OR covers `bucket/<prefix>*` with `prefix` being a non-empty prefix
///   that's narrower than or equal to the user's policy pattern.
/// - Returns `false` when only narrower Allows match (e.g. policy grants
///   `bucket/alice/*` but the request has no prefix or a wider one).
///
/// Only an Allow that grants read or list counts: a write-only grant on
/// the whole bucket shows no key. And an Unrestricted listing is never
/// filtered, so a Deny that can hide a key under the requested prefix
/// (any condition, any key pattern) keeps the request on the filtered path.
pub(crate) fn has_unrestricted_allow_for_bucket_prefix(
    permissions: &[Permission],
    bucket: &str,
    prefix: &str,
) -> bool {
    let requested_path = if prefix.is_empty() {
        bucket.to_string()
    } else {
        format!("{}/{}", bucket, prefix)
    };

    if permissions
        .iter()
        .any(|perm| deny_can_hide_keys_under(perm, bucket, prefix))
    {
        return false;
    }

    for perm in permissions {
        if perm.effect != "Allow" || !grants_discovery(perm) {
            continue;
        }
        if perm.conditions.is_some() {
            // A condition-bearing allow can admit this specific LIST request,
            // but it does not prove the whole requested prefix is visible.
            // Keep those requests on the filtered path.
            continue;
        }
        for res in &perm.resources {
            // Full wildcard Allow.
            if res == "*" {
                return true;
            }
            // Policy grants the entire bucket (or bucket-level).
            if res == bucket {
                return true;
            }
            if res == &format!("{}/*", bucket) {
                return true;
            }
            // Policy exactly matches the requested bucket+prefix OR is a
            // wider pattern that covers it (e.g. "bucket/alice*" covers
            // "bucket/alice/file.txt").
            if let Some(stripped) = res.strip_suffix('*') {
                if requested_path.starts_with(stripped) {
                    return true;
                }
            }
            if res == &requested_path {
                return true;
            }
        }
    }
    false
}

/// May this principal read EVERY key under `prefix` of `bucket` (the
/// folder that a delta shares its reference with)? The delta facts of an
/// object (storage type, stored size, reference SHA-256) depend on the
/// other objects of its folder, so only such a reader gets them (issue
/// #120): for anyone else they are a compression oracle on other users'
/// data.
///
/// True only when an unconditioned Allow that grants read covers the whole
/// prefix with a trailing `*` (or `*` alone), and no Deny that may refuse a
/// read can match a key under it (conditions are not evaluated: a Deny
/// that MAY fire counts). Pure; a write-only or list-only grant, or an
/// exact grant on the folder marker, is not enough.
pub(crate) fn can_read_whole_prefix(
    permissions: &[Permission],
    bucket: &str,
    prefix: &str,
) -> bool {
    let denied = permissions.iter().any(|perm| {
        perm.effect == "Deny"
            && grants_read(perm)
            && perm.resources.iter().any(|r| {
                resource_key_prefix(r, bucket)
                    .is_some_and(|d| d.starts_with(prefix) || prefix.starts_with(d.as_str()))
            })
    });
    if denied {
        return false;
    }
    let path = format!("{bucket}/{prefix}");
    permissions.iter().any(|perm| {
        perm.effect == "Allow"
            && perm.conditions.is_none()
            && grants_read(perm)
            && perm.resources.iter().any(|r| {
                let r = r.strip_prefix("arn:aws:s3:::").unwrap_or(r);
                match r.strip_suffix('*') {
                    Some(head) => !head.contains(['*', '?', '$']) && path.starts_with(head),
                    None => false,
                }
            })
    })
}

/// Does this statement's action set let a key show in a listing (read or
/// list)? Write, delete and admin alone do not.
fn grants_discovery(perm: &Permission) -> bool {
    grants_read(perm) || grants_list(perm)
}

fn grants_read(perm: &Permission) -> bool {
    perm.actions
        .iter()
        .any(|a| matches!(a.as_str(), "*" | "read" | "s3:GetObject" | "s3:*"))
}

fn grants_list(perm: &Permission) -> bool {
    perm.actions
        .iter()
        .any(|a| matches!(a.as_str(), "*" | "list" | "s3:ListBucket" | "s3:*"))
}

/// THE listing-Deny rule of both listing predicates (review A9): a name
/// (key or folder) is hidden when a Deny on LIST covers it. A Deny on READ
/// alone hides no name: AWS does not hide keys from ListBucket for a
/// GetObject Deny. An exact List Deny on the folder marker `a/b/` hides the
/// folder only, not the keys under it.
fn hidden_by_list_deny(
    user: &super::AuthenticatedUser,
    bucket: &str,
    name: &str,
    context: &Context,
) -> bool {
    // A LIST of the name itself: without `s3:prefix`, a negated prefix condition hides every name.
    let mut context = context.clone();
    context.insert(
        "s3:prefix".to_string(),
        iam_rs::ContextValue::String(name.to_string()),
    );
    user.is_explicitly_denied(S3Action::List, bucket, name, &context)
}

/// Can this Deny statement hide some key of `bucket` under `prefix` from a
/// listing? Conditions are not evaluated: a Deny that MAY fire counts.
fn deny_can_hide_keys_under(perm: &Permission, bucket: &str, prefix: &str) -> bool {
    perm.effect == "Deny"
        && grants_discovery(perm)
        && perm.resources.iter().any(|r| {
            resource_key_prefix(r, bucket)
                .is_some_and(|d| d.starts_with(prefix) || prefix.starts_with(d.as_str()))
        })
}

/// Pure: may a Deny statement of `user` hide some key of `bucket` under
/// `prefix`? When it may, the NAME `prefix` cannot be judged alone: a folded
/// listing name (`sec` for `secret/k` at delimiter `c`) is a prefix of the
/// protected key, and shows it unless a visible key lies under the name.
/// Conditions are not evaluated (a Deny that MAY fire counts).
pub fn deny_may_hide_keys_under(
    user: &super::AuthenticatedUser,
    bucket: &str,
    prefix: &str,
) -> bool {
    user.permissions()
        .iter()
        .any(|p| deny_can_hide_keys_under(p, bucket, prefix))
}

fn can_list_prefix_with_context(
    user: &super::AuthenticatedUser,
    bucket: &str,
    prefix: &str,
    request_context: &Context,
) -> bool {
    let mut context = request_context.clone();
    context.insert(
        "s3:prefix".to_string(),
        iam_rs::ContextValue::String(prefix.to_string()),
    );
    user.can_with_context(S3Action::List, bucket, "", &context)
}

fn resource_descends_from_prefix(resource: &str, bucket: &str, prefix: &str) -> bool {
    if resource == "*" {
        return true;
    }
    let prefix_path = format!("{}/{}", bucket, prefix);
    let resource_base = resource.strip_suffix('*').unwrap_or(resource);
    resource_base.starts_with(&prefix_path)
}

/// An unconditioned Allow on a resource under `prefix` makes the folder
/// navigable: one that grants LIST always (its keys list), one that grants
/// only READ unless a READ Deny fires for the folder (then nothing under it
/// can show).
fn descendant_allow_reaches(
    user: &super::AuthenticatedUser,
    bucket: &str,
    prefix: &str,
    context: &Context,
) -> bool {
    let read_denied = user.is_explicitly_denied(S3Action::Read, bucket, prefix, context);
    user.permissions().iter().any(|perm| {
        // Non-prefix request context cannot be proven here. Prefix-list
        // conditions are handled by can_list_prefix_with_context.
        perm.effect == "Allow"
            && perm.conditions.is_none()
            && (grants_list(perm) || (grants_read(perm) && !read_denied))
            && perm
                .resources
                .iter()
                .any(|r| resource_descends_from_prefix(r, bucket, prefix))
    })
}

/// Pure predicate: can this user see this object key in a LIST response?
///
/// Used by the bucket handler to post-filter the engine's list output
/// when the middleware set `ListScope::Filtered`. The rule: a user may
/// see a key if they have Read OR List permission on it — List alone
/// is enough because it's the same verb that gated the request itself,
/// and Read is a strict superset in intent (if you can read it, you
/// can also see it in the listing).
///
/// `context` is the request's policy context without the LIST keys
/// (`ListScope::Filtered` carries it): an `aws:SourceIp`-conditioned Deny
/// must fire here as it does on the request itself.
///
/// Kept as a free function so it is unit-testable without an HTTP stack.
pub fn user_can_see_listed_key(
    user: &super::AuthenticatedUser,
    bucket: &str,
    key: &str,
    context: &Context,
) -> bool {
    // The third disjunct evaluates the BUCKET ARN, which a Deny on a key
    // pattern (`b/secret/*`) never matches: a Deny on listing this key
    // must hide it whatever grants the listing.
    if hidden_by_list_deny(user, bucket, key, context) {
        return false;
    }
    user.can_with_context(S3Action::Read, bucket, key, context)
        || user.can_with_context(S3Action::List, bucket, key, context)
        // Prefix-conditioned list grants (the `$anonymous` public-prefix user,
        // and IAM users whose `list` permission carries an `s3:prefix`
        // StringLike condition on the bucket ARN) are NOT resolved by the two
        // calls above, which evaluate the object ARN without `s3:prefix`.
        // This third disjunct must therefore test THIS KEY against the
        // grant — NOT the request's `prefix` query parameter. Testing the
        // requested prefix waved through every key the backend returned for a
        // string-prefix match, so `?prefix=releases` (no delimiter, no auth)
        // leaked keys under a private sibling like `releases-internal/` that
        // merely shares the public prefix's name. A StringLike `releases/*`
        // does not match `releases-internal/...`, and the bare `releases`
        // pattern matches only the literal prefix object — so per-key
        // evaluation keeps legitimate keys visible while denying siblings.
        || can_list_prefix_with_context(user, bucket, key, context)
}

/// Pure predicate: can this user see/navigate a returned CommonPrefix?
///
/// `s3:ListBucket` is evaluated on the bucket ARN with `s3:prefix` in
/// request context, not on an object ARN such as `bucket/ror/`. This is
/// the important distinction for prefix-scoped IAM browsing.
pub fn user_can_see_common_prefix(
    user: &super::AuthenticatedUser,
    bucket: &str,
    prefix: &str,
    context: &Context,
) -> bool {
    // A List Deny that covers the prefix covers every key under it, so it
    // hides the folder name too, whatever grants the listing (the
    // bucket-ARN list disjunct below never sees a Deny on a key pattern).
    // The same rule as the per-key filter, so a visible key never sits in
    // a hidden folder.
    if hidden_by_list_deny(user, bucket, prefix, context) {
        return false;
    }
    user.can_with_context(S3Action::Read, bucket, prefix, context)
        || user.can_with_context(S3Action::List, bucket, prefix, context)
        || can_list_prefix_with_context(user, bucket, prefix, context)
        || descendant_allow_reaches(user, bucket, prefix, context)
}

/// Pure: key prefixes that together hold every key `user` can see in
/// `bucket` (review S12). A filtered LIST walks only these prefixes, so its
/// cost follows what the user can see, not the bucket size.
///
/// The set is a SUPERSET of the visible keys; the per-key filter still
/// decides each key (Deny, IP conditions). Derivation per Allow statement:
/// - a statement with a `StringLike`/`StringEquals` `s3:prefix` condition
///   admits only keys that match one of the condition values (the
///   object-ARN checks cannot pass without `s3:prefix` in the context);
/// - else each resource gives the literal text before its first wildcard.
///
/// `""` in the result means the whole bucket (a policy we cannot narrow).
/// The result is sorted and minimal: no entry is a prefix of another.
pub fn visible_key_prefixes(user: &super::AuthenticatedUser, bucket: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    // Only read/list grants show keys: a write-only prefix is no scan
    // target (its scan found nothing and spent the page budget).
    for perm in user
        .permissions()
        .iter()
        .filter(|p| p.effect == "Allow" && grants_discovery(p))
    {
        let resource_prefixes: Vec<String> = perm
            .resources
            .iter()
            .filter_map(|r| resource_key_prefix(r, bucket))
            .collect();
        if resource_prefixes.is_empty() {
            continue;
        }
        match condition_prefix_literals(perm.conditions.as_ref()) {
            Some(literals) => out.extend(literals),
            None => out.extend(resource_prefixes),
        }
    }
    minimal_prefix_set(out)
}

/// The text before the first pattern metacharacter (`*`, `?`, and `$` for
/// an unexpanded `${...}` variable).
fn literal_head(pattern: &str) -> (&str, bool) {
    match pattern.find(['*', '?', '$']) {
        Some(i) => (&pattern[..i], true),
        None => (pattern, false),
    }
}

/// The key prefix a resource pattern covers in `bucket`, or `None` when it
/// covers no key there. The bare bucket ARN counts as the whole bucket: an
/// unconditioned `list` on it lets every key through the `s3:prefix` check.
fn resource_key_prefix(resource: &str, bucket: &str) -> Option<String> {
    let resource = resource.strip_prefix("arn:aws:s3:::").unwrap_or(resource);
    let (head, wild) = literal_head(resource);
    let bucket_slash = format!("{bucket}/");
    if let Some(rest) = head.strip_prefix(&bucket_slash) {
        return Some(rest.to_string());
    }
    // The wildcard sits inside the bucket part (`*`, `rel*`), or the
    // resource is the bucket itself.
    let covers_bucket = if wild {
        bucket_slash.starts_with(head)
    } else {
        head == bucket
    };
    covers_bucket.then(String::new)
}

/// Literal heads of the `s3:prefix` values of a `StringLike`/`StringEquals`
/// operator, or `None` when the condition does not bound the key that way.
fn condition_prefix_literals(conditions: Option<&serde_json::Value>) -> Option<Vec<String>> {
    let ops = conditions?.as_object()?;
    for (op, keys) in ops {
        if op != "StringLike" && op != "StringEquals" {
            continue;
        }
        let Some(values) = keys.get("s3:prefix") else {
            continue;
        };
        let values: Vec<&str> = match values {
            serde_json::Value::String(s) => vec![s.as_str()],
            serde_json::Value::Array(a) => a.iter().filter_map(|v| v.as_str()).collect(),
            _ => continue,
        };
        return Some(
            values
                .into_iter()
                .map(|v| {
                    if op == "StringLike" {
                        literal_head(v).0.to_string()
                    } else {
                        v.to_string()
                    }
                })
                .collect(),
        );
    }
    None
}

/// Sorted, deduplicated, and with every entry that has another entry as its
/// prefix removed.
fn minimal_prefix_set(mut prefixes: Vec<String>) -> Vec<String> {
    prefixes.sort();
    prefixes.dedup();
    let mut out: Vec<String> = Vec::with_capacity(prefixes.len());
    for p in prefixes {
        // Sorted order puts a covering prefix before everything it covers.
        if out.last().is_some_and(|last| p.starts_with(last.as_str())) {
            continue;
        }
        out.push(p);
    }
    out
}

/// Pure gate for a batch `POST /bucket?delete` (DeleteObjects).
///
/// The request names no key: the keys are in the body, and the adapter
/// checks each one with the request context. A bucket-ARN check here
/// refused a user whose delete grant is prefix-scoped (`b/alice/*`), so
/// DeleteObjects was unusable for them (C7). Admit a caller that may delete
/// on the bucket at all; the per-key check decides every key.
pub fn may_attempt_batch_delete(
    user: &super::AuthenticatedUser,
    bucket: &str,
    context: &Context,
) -> bool {
    if user.can_with_context(S3Action::Delete, bucket, "", context) {
        return true;
    }
    !user.is_anonymous()
        && user.permissions().iter().any(|perm| {
            perm.effect == "Allow"
                && perm
                    .actions
                    .iter()
                    .any(|a| matches!(a.as_str(), "*" | "delete" | "s3:*" | "s3:DeleteObject"))
                && perm
                    .resources
                    .iter()
                    .any(|r| r == "*" || r == bucket || r.starts_with(&format!("{bucket}/")))
        })
}

/// Check if a permission set grants full admin access to a request from
/// `client_ip`: an Allow whose actions contain "*" or "admin" AND whose
/// resources contain "*", and whose conditions hold for that request.
/// An admin-shaped Deny removes admin whatever its conditions (fail closed).
pub(crate) fn is_admin(permissions: &[Permission], client_ip: Option<std::net::IpAddr>) -> bool {
    if permissions
        .iter()
        .any(|p| p.effect == "Deny" && admin_shaped(p))
    {
        return false;
    }
    permissions
        .iter()
        .any(|p| p.effect == "Allow" && admin_shaped(p) && admin_conditions_hold(p, client_ip))
}

/// Whether `permissions` (effective, templates expanded) make an admin for
/// SOME request: [`is_admin`] for no client IP, a few fixed addresses, and
/// the first and last address of every network the rules' conditions name.
/// A condition that holds for none of them counts as never holding.
pub(crate) fn may_be_admin(permissions: &[Permission]) -> bool {
    fn ips(v: &serde_json::Value, out: &mut Vec<std::net::IpAddr>) {
        match v {
            serde_json::Value::String(s) => {
                if let Ok(net) = s.parse::<ipnet::IpNet>() {
                    out.extend([net.network(), net.broadcast()]);
                } else if let Ok(ip) = s.parse() {
                    out.push(ip);
                }
            }
            serde_json::Value::Array(a) => a.iter().for_each(|x| ips(x, out)),
            serde_json::Value::Object(o) => o.values().for_each(|x| ips(x, out)),
            _ => {}
        }
    }
    let mut probes: Vec<std::net::IpAddr> = ["127.0.0.1", "203.0.113.1", "::1", "2001:db8::1"]
        .iter()
        .map(|s| s.parse().unwrap())
        .collect();
    for p in permissions {
        if let Some(c) = &p.conditions {
            ips(c, &mut probes);
        }
    }
    is_admin(permissions, None) || probes.into_iter().any(|ip| is_admin(permissions, Some(ip)))
}

fn admin_shaped(p: &Permission) -> bool {
    p.actions.iter().any(|a| a == "*" || a == "admin") && p.resources.iter().any(|r| r == "*")
}

/// Whether an admin-shaped Allow's conditions hold for an admin request.
/// The request context holds only `aws:SourceIp`, so a condition on any other
/// key does not hold; an unknown client IP satisfies no condition.
fn admin_conditions_hold(perm: &Permission, client_ip: Option<std::net::IpAddr>) -> bool {
    if perm.conditions.is_none() {
        return true;
    }
    let Some(ip) = client_ip else {
        return false;
    };
    let mut context = Context::default();
    insert_source_ip(&mut context, Some(ip));
    let policy = permission_to_iam_policy(perm);
    evaluate_iam(&[policy], S3Action::Admin, "admin", "", &context)
}

/// Check whether a permission rule matches the given action and resource.
fn matches_action_and_resource(
    perm: &Permission,
    action_str: &str,
    bucket: &str,
    key: &str,
) -> bool {
    let action_matches = perm.actions.iter().any(|a| a == "*" || a == action_str);
    if !action_matches {
        return false;
    }

    let resource = if key.is_empty() {
        bucket.to_string()
    } else {
        format!("{}/{}", bucket, key)
    };

    perm.resources
        .iter()
        .any(|pattern| matches_resource(pattern, &resource))
}

/// Match a resource string against a pattern.
/// Patterns: "bucket/*" (prefix + bucket-level), "bucket/exact" (exact), "*" (everything).
/// "bucket/*" also matches the bucket itself (for list operations).
fn matches_resource(pattern: &str, resource: &str) -> bool {
    if pattern == "*" {
        return true;
    }
    if let Some(prefix) = pattern.strip_suffix('*') {
        if resource.starts_with(prefix) {
            return true;
        }
        if let Some(bucket_prefix) = prefix.strip_suffix('/') {
            return resource == bucket_prefix;
        }
        false
    } else {
        resource == pattern
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_iam_rs_basic_evaluation() {
        let perm = Permission {
            id: 0,
            effect: "Allow".into(),
            actions: vec!["read".into()],
            resources: vec!["*".into()],
            conditions: None,
        };
        let policy = permission_to_iam_policy(&perm);

        let result = evaluate_iam(
            &[policy],
            S3Action::Read,
            "bucket",
            "key",
            &Default::default(),
        );
        assert!(result, "iam-rs should allow read on * for bucket/key");
    }

    #[test]
    fn test_evaluate_iam_deny_with_prefix_condition() {
        // Deny list on beshu/* when s3:prefix starts with "."
        let allow = Permission {
            id: 0,
            effect: "Allow".into(),
            actions: vec!["read".into(), "list".into()],
            resources: vec!["beshu/ror/builds/*".into()],
            conditions: None,
        };
        // Resource is "beshu" (bucket-level) — s3:ListBucket operates on the bucket ARN,
        // not on objects. The s3:prefix condition restricts what can be listed.
        let deny = Permission {
            id: 1,
            effect: "Deny".into(),
            actions: vec!["list".into()],
            resources: vec!["beshu".into()],
            conditions: Some(serde_json::json!({"StringLike": {"s3:prefix": ".*"}})),
        };

        let policies: Vec<IAMPolicy> = [allow, deny].iter().map(permission_to_iam_policy).collect();

        // The middleware uses three checks for LIST:
        // 1. can_with_context() — evaluate_iam with context
        // 2. is_explicitly_denied() — check if a Deny rule matches
        // 3. can_see_bucket() — fallback for prefix-scoped allows
        //
        // For dotfile prefix: Deny matches (condition satisfied) → is_explicitly_denied = true → blocked
        // For ror/builds/ prefix: Deny doesn't match (condition not satisfied) → not explicitly denied → can_see_bucket allows

        let dotfile_ctx = Context::new().with_string("s3:prefix", ".deltaglider/");
        let builds_ctx = Context::new().with_string("s3:prefix", "ror/builds/");

        // Dotfile prefix: explicitly denied (Deny condition matches)
        assert!(
            is_explicitly_denied_iam(&policies, S3Action::List, "beshu", "", &dotfile_ctx),
            "dotfile prefix should trigger explicit Deny"
        );

        // Normal prefix: NOT explicitly denied (condition doesn't match)
        assert!(
            !is_explicitly_denied_iam(&policies, S3Action::List, "beshu", "", &builds_ctx),
            "ror/builds/ prefix should NOT trigger Deny"
        );

        // No prefix: NOT explicitly denied
        assert!(
            !is_explicitly_denied_iam(&policies, S3Action::List, "beshu", "", &Default::default()),
            "empty prefix should NOT trigger Deny"
        );
    }

    /// docs/product/how-to/restrict-access-with-conditions.md: a LIST is a
    /// request on the bucket, so a `StringNotLike s3:prefix home/dana/*` Deny
    /// of `db-archive` refuses a listing of `home/` or of the root (the
    /// middleware sets `s3:prefix` to `""` then); a Deny of `db-archive/*`
    /// never matches a listing.
    #[test]
    fn a_string_not_like_deny_on_the_bucket_refuses_listings_outside_the_home_folder() {
        let denied = |resource: &str, prefix: &str| {
            let allow = Permission {
                id: 1,
                effect: "Allow".into(),
                actions: vec![
                    "read".into(),
                    "write".into(),
                    "list".into(),
                    "delete".into(),
                ],
                resources: vec!["db-archive/home/dana/*".into()],
                conditions: None,
            };
            let deny = Permission {
                id: 2,
                effect: "Deny".into(),
                actions: vec!["list".into()],
                resources: vec![resource.into()],
                conditions: Some(
                    serde_json::json!({"StringNotLike": {"s3:prefix": "home/dana/*"}}),
                ),
            };
            let policies: Vec<IAMPolicy> =
                [allow, deny].iter().map(permission_to_iam_policy).collect();
            let ctx = Context::new().with_string("s3:prefix", prefix);
            let compiled = super::super::compiled::CompiledPolicy::new(&policies);
            let by_compiled =
                is_explicitly_denied_compiled(&compiled, S3Action::List, "db-archive", "", &ctx);
            let by_iam_rs =
                is_explicitly_denied_iam(&policies, S3Action::List, "db-archive", "", &ctx);
            assert_eq!(by_compiled, by_iam_rs, "{resource} {prefix}");
            by_iam_rs
        };
        assert!(denied("db-archive", "home/"), "prefix=home/");
        assert!(denied("db-archive", ""), "no prefix");
        assert!(!denied("db-archive", "home/dana/reports/"));
        assert!(
            !denied("db-archive/*", "home/"),
            "an object glob never matches a LIST"
        );
    }

    #[test]
    fn test_evaluate_iam_allows_multiple_list_prefix_conditions_including_root() {
        let allow = Permission {
            id: 1,
            effect: "Allow".into(),
            actions: vec!["list".into()],
            resources: vec!["beshu".into()],
            conditions: Some(serde_json::json!({
                "StringLike": {
                    "s3:prefix": ["", "ror/", "ror/builds/", "ror/e2e_reports/"]
                }
            })),
        };
        let policies = vec![permission_to_iam_policy(&allow)];

        let root_ctx = Context::new().with_string("s3:prefix", "");
        let ror_ctx = Context::new().with_string("s3:prefix", "ror/");
        let denied_ctx = Context::new().with_string("s3:prefix", "private/");

        assert!(evaluate_iam(
            &policies,
            S3Action::List,
            "beshu",
            "",
            &root_ctx
        ));
        assert!(evaluate_iam(
            &policies,
            S3Action::List,
            "beshu",
            "",
            &ror_ctx
        ));
        assert!(!evaluate_iam(
            &policies,
            S3Action::List,
            "beshu",
            "",
            &denied_ctx
        ));
    }

    #[test]
    fn test_evaluate_iam_condition_not_matched_skips_rule() {
        // Deny with condition that doesn't match — rule should be skipped
        let allow = Permission {
            id: 0,
            effect: "Allow".into(),
            actions: vec!["*".into()],
            resources: vec!["*".into()],
            conditions: None,
        };
        let deny_with_condition = Permission {
            id: 1,
            effect: "Deny".into(),
            actions: vec!["*".into()],
            resources: vec!["*".into()],
            conditions: Some(serde_json::json!({"IpAddress": {"aws:SourceIp": "10.0.0.0/8"}})),
        };

        let policies: Vec<IAMPolicy> = [allow, deny_with_condition]
            .iter()
            .map(permission_to_iam_policy)
            .collect();

        // Request from 192.168.1.1 — doesn't match 10.0.0.0/8, so deny is skipped
        let ctx = Context::new().with_string("aws:SourceIp", "192.168.1.1");
        assert!(
            evaluate_iam(&policies, S3Action::Read, "bucket", "key", &ctx),
            "should be allowed — deny condition doesn't match"
        );

        // Request from 10.1.2.3 — matches 10.0.0.0/8, deny applies
        let ctx_deny = Context::new().with_string("aws:SourceIp", "10.1.2.3");
        assert!(
            !evaluate_iam(&policies, S3Action::Read, "bucket", "key", &ctx_deny),
            "should be denied — source IP matches deny condition"
        );
    }

    #[test]
    fn test_evaluate_allow_read() {
        let perms = vec![Permission {
            id: 0,
            effect: "Allow".into(),
            actions: vec!["read".into()],
            resources: vec!["releases/*".into()],
            conditions: None,
        }];

        assert!(evaluate(&perms, S3Action::Read, "releases", "v1.zip"));
        assert!(!evaluate(&perms, S3Action::Write, "releases", "v1.zip"));
        assert!(!evaluate(
            &perms,
            S3Action::Read,
            "other-bucket",
            "file.txt"
        ));
    }

    #[test]
    fn test_evaluate_wildcard_action() {
        let perms = vec![Permission {
            id: 0,
            effect: "Allow".into(),
            actions: vec!["*".into()],
            resources: vec!["*".into()],
            conditions: None,
        }];

        assert!(evaluate(&perms, S3Action::Read, "any", "key"));
        assert!(evaluate(&perms, S3Action::Delete, "any", "key"));
        assert!(evaluate(&perms, S3Action::Admin, "any", ""));
    }

    #[test]
    fn test_evaluate_no_permissions_denies() {
        let perms: Vec<Permission> = vec![];
        assert!(!evaluate(&perms, S3Action::Read, "bucket", "key"));
    }

    #[test]
    fn test_evaluate_multiple_rules() {
        let perms = vec![
            Permission {
                id: 0,
                effect: "Allow".into(),
                actions: vec!["read".into(), "list".into()],
                resources: vec!["releases/*".into()],
                conditions: None,
            },
            Permission {
                id: 0,
                effect: "Allow".into(),
                actions: vec!["write".into()],
                resources: vec!["uploads/*".into()],
                conditions: None,
            },
        ];

        assert!(evaluate(&perms, S3Action::Read, "releases", "v1.zip"));
        assert!(evaluate(&perms, S3Action::List, "releases", ""));
        assert!(evaluate(&perms, S3Action::Write, "uploads", "file.bin"));
        assert!(!evaluate(&perms, S3Action::Write, "releases", "v1.zip"));
        assert!(!evaluate(&perms, S3Action::Delete, "releases", "v1.zip"));
    }

    #[test]
    fn test_evaluate_exact_resource() {
        let perms = vec![Permission {
            id: 0,
            effect: "Allow".into(),
            actions: vec!["read".into()],
            resources: vec!["specific-bucket/exact-key.txt".into()],
            conditions: None,
        }];

        assert!(evaluate(
            &perms,
            S3Action::Read,
            "specific-bucket",
            "exact-key.txt"
        ));
        assert!(!evaluate(
            &perms,
            S3Action::Read,
            "specific-bucket",
            "other-key.txt"
        ));
    }

    #[test]
    fn test_evaluate_bucket_level() {
        let perms = vec![Permission {
            id: 0,
            effect: "Allow".into(),
            actions: vec!["list".into()],
            resources: vec!["my-bucket".into()],
            conditions: None,
        }];

        assert!(evaluate(&perms, S3Action::List, "my-bucket", ""));
        assert!(!evaluate(&perms, S3Action::List, "my-bucket", "prefix/"));
    }

    #[test]
    fn test_evaluate_bucket_wildcard() {
        let perms = vec![Permission {
            id: 0,
            effect: "Allow".into(),
            actions: vec!["list".into(), "read".into()],
            resources: vec!["my-bucket/*".into()],
            conditions: None,
        }];

        assert!(evaluate(&perms, S3Action::Read, "my-bucket", "file.txt"));
        assert!(evaluate(&perms, S3Action::List, "my-bucket", ""));
    }

    #[test]
    fn test_matches_resource_patterns() {
        assert!(matches_resource("*", "anything/at/all"));
        assert!(matches_resource("releases/*", "releases/v1.zip"));
        assert!(matches_resource("releases/*", "releases/sub/dir/file"));
        assert!(!matches_resource("releases/*", "other/file"));
        assert!(matches_resource("exact", "exact"));
        assert!(!matches_resource("exact", "not-exact"));
    }

    #[test]
    fn test_deny_overrides_allow() {
        let perms = vec![
            Permission {
                id: 0,
                effect: "Allow".into(),
                actions: vec!["*".into()],
                resources: vec!["*".into()],
                conditions: None,
            },
            Permission {
                id: 1,
                effect: "Deny".into(),
                actions: vec!["delete".into()],
                resources: vec!["releases/*".into()],
                conditions: None,
            },
        ];

        assert!(evaluate(&perms, S3Action::Read, "releases", "v1.zip"));
        assert!(!evaluate(&perms, S3Action::Delete, "releases", "v1.zip"));
        assert!(evaluate(&perms, S3Action::Delete, "uploads", "file.bin"));
    }

    #[test]
    fn test_deny_all_blocks_everything() {
        let perms = vec![
            Permission {
                id: 0,
                effect: "Allow".into(),
                actions: vec!["*".into()],
                resources: vec!["*".into()],
                conditions: None,
            },
            Permission {
                id: 1,
                effect: "Deny".into(),
                actions: vec!["*".into()],
                resources: vec!["*".into()],
                conditions: None,
            },
        ];

        assert!(!evaluate(&perms, S3Action::Read, "any", "key"));
        assert!(!evaluate(&perms, S3Action::Write, "any", "key"));
        assert!(!evaluate(&perms, S3Action::Delete, "any", "key"));
        assert!(!evaluate(&perms, S3Action::List, "any", ""));
        assert!(!evaluate(&perms, S3Action::Admin, "any", ""));
    }

    #[test]
    fn test_allow_without_deny() {
        let perms = vec![Permission {
            id: 0,
            effect: "Allow".into(),
            actions: vec!["read".into(), "list".into()],
            resources: vec!["*".into()],
            conditions: None,
        }];

        assert!(evaluate(&perms, S3Action::Read, "bucket", "key"));
        assert!(evaluate(&perms, S3Action::List, "bucket", ""));
        assert!(!evaluate(&perms, S3Action::Write, "bucket", "key"));
        assert!(!evaluate(&perms, S3Action::Delete, "bucket", "key"));
    }

    #[test]
    fn test_mixed_deny_allow() {
        let perms = vec![
            Permission {
                id: 0,
                effect: "Allow".into(),
                actions: vec!["read".into(), "write".into(), "list".into()],
                resources: vec!["*".into()],
                conditions: None,
            },
            Permission {
                id: 1,
                effect: "Deny".into(),
                actions: vec!["write".into()],
                resources: vec!["releases/*".into()],
                conditions: None,
            },
        ];

        assert!(evaluate(&perms, S3Action::Read, "releases", "v1.zip"));
        assert!(!evaluate(&perms, S3Action::Write, "releases", "v1.zip"));
        assert!(evaluate(&perms, S3Action::Write, "uploads", "file.bin"));
        assert!(evaluate(&perms, S3Action::List, "releases", ""));
    }

    #[test]
    fn test_is_admin_with_allow() {
        let perms = vec![Permission {
            id: 0,
            effect: "Allow".into(),
            actions: vec!["*".into()],
            resources: vec!["*".into()],
            conditions: None,
        }];
        assert!(is_admin(&perms, None));
    }

    /// B005: a Full Access rule scoped by `aws:SourceIp` grants no admin to a
    /// request from outside that range.
    #[test]
    fn is_admin_honours_ip_condition_on_allow() {
        let perms = vec![Permission {
            id: 0,
            effect: "Allow".into(),
            actions: vec!["*".into()],
            resources: vec!["*".into()],
            conditions: Some(serde_json::json!({"IpAddress": {"aws:SourceIp": "10.0.0.0/8"}})),
        }];
        let inside = Some("10.1.2.3".parse().unwrap());
        let outside = Some("203.0.113.9".parse().unwrap());
        assert!(is_admin(&perms, inside));
        assert!(
            !is_admin(&perms, outside),
            "admin from outside the IP range"
        );
        assert!(!is_admin(&perms, None), "admin from an unknown IP");

        // A condition on a key an admin request does not carry never holds.
        let prefix_only = vec![Permission {
            conditions: Some(serde_json::json!({"StringLike": {"s3:prefix": "a/"}})),
            ..perms[0].clone()
        }];
        assert!(!is_admin(&prefix_only, inside));
    }

    #[test]
    fn test_is_admin_denied_by_deny_rule() {
        let perms = vec![
            Permission {
                id: 0,
                effect: "Allow".into(),
                actions: vec!["*".into()],
                resources: vec!["*".into()],
                conditions: None,
            },
            Permission {
                id: 1,
                effect: "Deny".into(),
                actions: vec!["admin".into()],
                resources: vec!["*".into()],
                conditions: None,
            },
        ];
        assert!(!is_admin(&perms, None));
    }

    #[test]
    fn test_is_admin_not_admin_without_wildcard_resource() {
        let perms = vec![Permission {
            id: 0,
            effect: "Allow".into(),
            actions: vec!["*".into()],
            resources: vec!["my-bucket/*".into()],
            conditions: None,
        }];
        assert!(!is_admin(&perms, None));
    }

    #[test]
    fn test_has_any_on_bucket() {
        let perms = vec![Permission {
            id: 0,
            effect: "Allow".into(),
            actions: vec!["read".into()],
            resources: vec!["my-bucket/prefix/*".into()],
            conditions: None,
        }];
        assert!(has_any_on_bucket(&perms, "my-bucket"));
        assert!(!has_any_on_bucket(&perms, "other-bucket"));
    }

    #[test]
    fn test_has_any_on_bucket_wildcard() {
        let perms = vec![Permission {
            id: 0,
            effect: "Allow".into(),
            actions: vec!["read".into()],
            resources: vec!["*".into()],
            conditions: None,
        }];
        assert!(has_any_on_bucket(&perms, "any-bucket"));
    }

    // === has_unrestricted_allow_for_bucket_prefix — C1 security fix ===

    fn p(effect: &str, actions: &[&str], resources: &[&str]) -> Permission {
        Permission {
            id: 0,
            effect: effect.into(),
            actions: actions.iter().map(|s| s.to_string()).collect(),
            resources: resources.iter().map(|s| s.to_string()).collect(),
            conditions: None,
        }
    }

    /// Review3 #11: an Unrestricted listing is never filtered, so a Deny
    /// that can hide a key under the requested prefix forces Filtered.
    #[test]
    fn a_deny_carve_out_is_not_unrestricted() {
        let perms = vec![
            p("Allow", &["read", "list"], &["carve", "carve/*"]),
            p("Deny", &["read", "list"], &["carve/secret/*"]),
        ];
        assert!(!has_unrestricted_allow_for_bucket_prefix(
            &perms, "carve", ""
        ));
        assert!(!has_unrestricted_allow_for_bucket_prefix(
            &perms,
            "carve",
            "secret/x/"
        ));
        assert!(!has_unrestricted_allow_for_bucket_prefix(
            &perms, "carve", "sec"
        ));
        // The Deny cannot match a key under `pub/`.
        assert!(has_unrestricted_allow_for_bucket_prefix(
            &perms, "carve", "pub/"
        ));
        // A Deny on another bucket, or on writes only, hides nothing here.
        let perms = vec![
            p("Allow", &["read", "list"], &["carve/*"]),
            p("Deny", &["read"], &["other/*"]),
            p("Deny", &["write", "delete"], &["carve/*"]),
        ];
        assert!(has_unrestricted_allow_for_bucket_prefix(
            &perms, "carve", ""
        ));
        let perms = vec![p("Allow", &["*"], &["*"]), p("Deny", &["*"], &["*"])];
        assert!(!has_unrestricted_allow_for_bucket_prefix(&perms, "b", ""));
    }

    /// Review3 #11: the per-key filter hides a key a Deny on listing
    /// matches, although the bucket-ARN list grant admits every key.
    #[test]
    fn a_deny_carve_out_hides_the_key_in_the_per_key_filter() {
        let perms = vec![
            p("Allow", &["read", "list"], &["carve", "carve/*"]),
            p("Deny", &["read", "list"], &["carve/secret/*"]),
        ];
        let user = crate::iam::AuthenticatedUser::new("u", "AK", perms);
        let ctx = Context::new();
        assert!(user_can_see_listed_key(&user, "carve", "pub/a.txt", &ctx));
        assert!(!user_can_see_listed_key(
            &user,
            "carve",
            "secret/b.txt",
            &ctx
        ));
    }

    fn user_of(perms: Vec<Permission>) -> crate::iam::AuthenticatedUser {
        crate::iam::AuthenticatedUser::new("u", "AK", perms)
    }

    fn with_cond(mut perm: Permission, cond: serde_json::Value) -> Permission {
        perm.conditions = Some(cond);
        perm
    }

    /// B027: a Deny carve-out also hides the folder names under it: a
    /// delimiter LIST of `secret/` must not show `secret/projX/`.
    #[test]
    fn a_deny_carve_out_hides_the_common_prefixes_under_it() {
        let user = user_of(vec![
            p("Allow", &["read", "list"], &["carve", "carve/*"]),
            p("Deny", &["read", "list"], &["carve/secret/*"]),
        ]);
        let ctx = Context::new();
        assert!(user_can_see_common_prefix(&user, "carve", "pub/", &ctx));
        assert!(!user_can_see_common_prefix(
            &user,
            "carve",
            "secret/projX/",
            &ctx
        ));
    }

    /// Review A9: a Deny on READ alone hides no name (AWS: a GetObject Deny
    /// does not hide keys from ListBucket). The B027 guard hid the folder
    /// while the per-key filter listed every key in it.
    #[test]
    fn a_read_only_deny_hides_no_name() {
        let user = user_of(vec![
            p("Allow", &["read", "list"], &["carve", "carve/*"]),
            p("Deny", &["read"], &["carve/secret/*"]),
        ]);
        let ctx = Context::new();
        assert!(user_can_see_listed_key(&user, "carve", "secret/x", &ctx));
        assert!(
            user_can_see_common_prefix(&user, "carve", "secret/", &ctx),
            "the folder is hidden while its keys are listed"
        );
    }

    const A9_ACTIONS: &[&[&str]] = &[&["read"], &["list"], &["read", "list"], &["*"]];
    const A9_ALLOW: &[&str] = &["b/a/*", "b/a/b/*", "b/c/*", "b/*", "b", "b/a/b/k"];
    const A9_DENY: &[&str] = &["b/a/*", "b/a/b/*", "b/c/*", "b/*"];
    const A9_KEYS: &[&str] = &["a/k", "a/b/k", "a/b/c/k", "c/d/k", "c/k"];

    proptest::proptest! {
        #![proptest_config(proptest::prelude::ProptestConfig::with_cases(512))]
        /// Review A9 guard: the two listing predicates agree — a key the
        /// per-key filter shows never sits in a folder the folder
        /// predicate hides.
        #[test]
        fn a_visible_key_never_sits_in_a_hidden_folder(
            allows in proptest::collection::vec(
                (proptest::sample::select(A9_ACTIONS), proptest::sample::select(A9_ALLOW)),
                1..4),
            denies in proptest::collection::vec(
                (proptest::sample::select(A9_ACTIONS), proptest::sample::select(A9_DENY)),
                0..3),
            key in proptest::sample::select(A9_KEYS),
        ) {
            let mut perms: Vec<Permission> =
                allows.iter().map(|(a, r)| p("Allow", a, &[r])).collect();
            perms.extend(denies.iter().map(|(a, r)| p("Deny", a, &[r])));
            let user = user_of(perms);
            let ctx = Context::new();
            if user_can_see_listed_key(&user, "b", key, &ctx) {
                for (i, _) in key.match_indices('/') {
                    let folder = &key[..=i];
                    proptest::prop_assert!(
                        user_can_see_common_prefix(&user, "b", folder, &ctx),
                        "key {key} is visible, folder {folder} is hidden"
                    );
                }
            }
        }
    }

    /// A read Deny still hides a folder that only a read grant reaches.
    #[test]
    fn a_read_deny_hides_a_folder_only_read_reaches() {
        let user = user_of(vec![
            p("Allow", &["read"], &["carve/secret/a/*"]),
            p("Deny", &["read"], &["carve/secret/*"]),
        ]);
        let ctx = Context::new();
        assert!(!user_can_see_common_prefix(&user, "carve", "secret/", &ctx));
    }

    /// B028: iam-rs reads a negated operator with several values as "misses
    /// at least one value" (AWS: "matches none"). Validation refuses the
    /// shape; a stored Allow with it grants nothing; one value still works.
    #[test]
    fn multi_valued_negated_conditions_are_refused() {
        let allow = p("Allow", &["read"], &["b/*"]);
        let deny_outside = with_cond(
            p("Deny", &["read"], &["b/*"]),
            serde_json::json!({"NotIpAddress": {"aws:SourceIp": ["10.0.0.0/8", "192.168.0.0/16"]}}),
        );
        let err = validate_permissions(&[allow.clone(), deny_outside]).unwrap_err();
        assert!(err.contains("NotIpAddress"), "{err}");

        let deny_one = with_cond(
            p("Deny", &["read"], &["b/*"]),
            serde_json::json!({"NotIpAddress": {"aws:SourceIp": "10.0.0.0/8"}}),
        );
        assert!(validate_permissions(&[allow.clone(), deny_one.clone()]).is_ok());
        let policies: Vec<_> = [allow, deny_one]
            .iter()
            .map(permission_to_iam_policy)
            .collect();
        let mut inside = Context::new();
        insert_source_ip(&mut inside, Some("10.1.2.3".parse().unwrap()));
        assert!(evaluate_iam(&policies, S3Action::Read, "b", "k", &inside));
        let mut outside = Context::new();
        insert_source_ip(&mut outside, Some("203.0.113.9".parse().unwrap()));
        assert!(!evaluate_iam(&policies, S3Action::Read, "b", "k", &outside));

        let not_secret = with_cond(
            p("Allow", &["list"], &["b"]),
            serde_json::json!({"StringNotLike": {"s3:prefix": ["secret/*", "private/*"]}}),
        );
        assert!(validate_permissions(std::slice::from_ref(&not_secret)).is_err());
        let policies = vec![permission_to_iam_policy(&not_secret)];
        let mut ctx = Context::new();
        ctx.insert(
            "s3:prefix".to_string(),
            iam_rs::ContextValue::String("secret/x".into()),
        );
        assert!(
            !evaluate_iam(&policies, S3Action::List, "b", "", &ctx),
            "StringNotLike [secret/*, private/*] let secret/x through"
        );
    }

    /// AWS: a negated operator holds when the request has no value for its
    /// key (iam-rs 0.15); `Null` takes "true" as text. The first rows are
    /// Allows that the save refuses (option B), so they are built raw.
    #[test]
    fn a_negated_condition_holds_when_the_key_is_absent() {
        let cases = [
            (
                "Allow",
                serde_json::json!({"StringNotLike": {"s3:prefix": "secret/*"}}),
                S3Action::Read,
                true,
            ),
            (
                "Allow",
                serde_json::json!({"StringNotEquals": {"s3:delimiter": "/"}}),
                S3Action::List,
                true,
            ),
            (
                "Allow",
                serde_json::json!({"StringNotLikeIfExists": {"s3:prefix": "a*"}}),
                S3Action::Read,
                true,
            ),
            (
                "Allow",
                serde_json::json!({"StringLike": {"s3:prefix": "secret/*"}}),
                S3Action::Read,
                false,
            ),
            (
                "Allow",
                serde_json::json!({"Null": {"s3:delimiter": "true"}}),
                S3Action::Read,
                true,
            ),
            (
                "Allow",
                serde_json::json!({"Null": {"s3:delimiter": "false"}}),
                S3Action::Read,
                false,
            ),
            (
                "Deny",
                serde_json::json!({"NotIpAddress": {"aws:SourceIp": "10.0.0.0/8"}}),
                S3Action::Read,
                false,
            ),
        ];
        for (i, (effect, cond, action, want)) in cases.into_iter().enumerate() {
            let rule = with_cond(p(effect, &["read", "list"], &["b/*"]), cond.clone());
            let saved = validate_permissions(std::slice::from_ref(&rule));
            assert_eq!(saved.is_ok(), i >= 3, "{cond}: {saved:?}");
            let block = parse_conditions(&IAMEffect::Deny, &cond).unwrap();
            let mut stmt = IAMStatement::new(if effect == "Deny" {
                IAMEffect::Deny
            } else {
                IAMEffect::Allow
            })
            .with_action(IAMAction::Multiple(vec!["s3:*".into()]))
            .with_resource(IAMResource::Multiple(vec!["arn:aws:s3:::b/*".into()]));
            stmt.condition = Some(block);
            let mut policies = vec![IAMPolicy::new().add_statement(stmt)];
            if effect == "Deny" {
                policies.push(permission_to_iam_policy(&p(
                    "Allow",
                    &["read", "list"],
                    &["b/*"],
                )));
            }
            assert_eq!(
                evaluate_iam(&policies, action, "b", "k", &Context::new()),
                want,
                "{effect} {cond} {action:?}"
            );
        }
    }

    /// A positive `ForAllValues:` operator is true for a request without the
    /// key or with an empty one (AWS, iam-rs 0.15): refused, and a stored
    /// Allow with it grants nothing, so a root LIST stays refused.
    #[test]
    fn for_all_values_grants_nothing_on_an_absent_or_empty_key() {
        let rule = with_cond(
            p("Allow", &["read", "list"], &["b/*"]),
            serde_json::json!({"ForAllValues:StringLike": {"s3:prefix": "home/*"}}),
        );
        assert!(validate_permissions(std::slice::from_ref(&rule)).is_err());
        let policies = vec![permission_to_iam_policy(&rule)];
        let root = Context::new().with_string("s3:prefix", "");
        assert!(!evaluate_iam(&policies, S3Action::List, "b", "", &root));
        assert!(!evaluate_iam(
            &policies,
            S3Action::Read,
            "b",
            "k",
            &Context::new()
        ));
    }

    /// iam-rs 0.15 reads a negated text operator on a number key as true:
    /// refused, and a stored Allow with it grants nothing.
    #[test]
    fn a_text_operator_on_a_number_key_grants_nothing() {
        let rule = with_cond(
            p("Allow", &["list"], &["b"]),
            serde_json::json!({"StringNotEquals": {"s3:max-keys": "5"}}),
        );
        assert!(validate_permissions(std::slice::from_ref(&rule)).is_err());
        let policies = vec![permission_to_iam_policy(&rule)];
        let mut ctx = Context::new();
        ctx.insert("s3:max-keys".into(), iam_rs::ContextValue::Number(5.0));
        assert!(!evaluate_iam(&policies, S3Action::List, "b", "", &ctx));
    }

    /// The documented recipe: a Deny on `list` with `StringNotLike` on
    /// `s3:prefix` hides only the names outside its pattern in a filtered
    /// LIST, which evaluates each name as the prefix of a LIST.
    #[test]
    fn a_negated_prefix_list_deny_hides_only_names_outside_its_pattern() {
        let user = user_of(vec![
            p(
                "Allow",
                &["read", "write", "list", "delete"],
                &["db-archive/home/dana/*"],
            ),
            p("Allow", &["read"], &["db-archive/shared/*"]),
            with_cond(
                p("Deny", &["list"], &["db-archive/*"]),
                serde_json::json!({"StringNotLike": {"s3:prefix": "home/dana/*"}}),
            ),
        ]);
        let ctx = Context::new();
        assert!(user_can_see_listed_key(
            &user,
            "db-archive",
            "home/dana/reports/x",
            &ctx
        ));
        assert!(user_can_see_common_prefix(
            &user,
            "db-archive",
            "home/dana/reports/",
            &ctx
        ));
        assert!(!user_can_see_listed_key(
            &user,
            "db-archive",
            "shared/x",
            &ctx
        ));
        assert!(!user_can_see_common_prefix(
            &user,
            "db-archive",
            "shared/",
            &ctx
        ));
    }

    /// B075: a condition value iam-rs cannot evaluate (a /33 network) must
    /// fail validation, and at runtime a Deny that errors must still deny
    /// in the LIST filter.
    #[test]
    fn an_unevaluable_condition_value_fails_closed() {
        let allow = p("Allow", &["read", "list"], &["b/*"]);
        let deny = with_cond(
            p("Deny", &["read", "list"], &["b/secret/*"]),
            serde_json::json!({"IpAddress": {"aws:SourceIp": "10.0.0.0/33"}}),
        );
        assert!(
            validate_permissions(&[allow.clone(), deny.clone()]).is_err(),
            "a /33 network passed validation"
        );
        let user = user_of(vec![allow, deny]);
        let mut ctx = Context::new();
        insert_source_ip(&mut ctx, Some("10.0.0.5".parse().unwrap()));
        assert!(!user_can_see_listed_key(&user, "b", "secret/x", &ctx));
    }

    /// Review3 #10: a write-only grant shows no key, so it neither makes a
    /// listing Unrestricted nor becomes a scan target.
    #[test]
    fn a_write_only_grant_is_neither_unrestricted_nor_visible() {
        let perms = vec![
            p("Allow", &["write"], &["b/*"]),
            p("Allow", &["read", "list"], &["b/releases/*"]),
        ];
        assert!(!has_unrestricted_allow_for_bucket_prefix(&perms, "b", ""));
        let user = crate::iam::AuthenticatedUser::new("u", "AK", perms);
        assert_eq!(
            visible_key_prefixes(&user, "b"),
            vec!["releases/".to_string()]
        );
    }

    #[test]
    fn test_unrestricted_wildcard_is_unrestricted() {
        let perms = vec![Permission {
            id: 0,
            effect: "Allow".into(),
            actions: vec!["read".into()],
            resources: vec!["*".into()],
            conditions: None,
        }];
        assert!(has_unrestricted_allow_for_bucket_prefix(
            &perms, "anything", ""
        ));
        assert!(has_unrestricted_allow_for_bucket_prefix(
            &perms, "anything", "pfx"
        ));
    }

    #[test]
    fn test_unrestricted_full_bucket_slash_star() {
        let perms = vec![Permission {
            id: 0,
            effect: "Allow".into(),
            actions: vec!["read".into()],
            resources: vec!["prod/*".into()],
            conditions: None,
        }];
        assert!(has_unrestricted_allow_for_bucket_prefix(&perms, "prod", ""));
        assert!(has_unrestricted_allow_for_bucket_prefix(
            &perms, "prod", "alice/"
        ));
        assert!(!has_unrestricted_allow_for_bucket_prefix(
            &perms, "other", ""
        ));
    }

    #[test]
    fn test_prefix_scoped_is_not_unrestricted_for_empty_prefix() {
        // Classic C1 attack: policy grants "prod/alice/*", user calls LIST
        // with empty prefix. Must NOT be treated as unrestricted.
        let perms = vec![Permission {
            id: 0,
            effect: "Allow".into(),
            actions: vec!["read".into()],
            resources: vec!["prod/alice/*".into()],
            conditions: None,
        }];
        assert!(!has_unrestricted_allow_for_bucket_prefix(
            &perms, "prod", ""
        ));
    }

    #[test]
    fn test_prefix_scoped_is_unrestricted_for_matching_prefix() {
        // Same policy but narrower LIST — requesting the exact prefix
        // the policy allows. User SHOULD get unrestricted within that scope.
        let perms = vec![Permission {
            id: 0,
            effect: "Allow".into(),
            actions: vec!["read".into()],
            resources: vec!["prod/alice/*".into()],
            conditions: None,
        }];
        assert!(has_unrestricted_allow_for_bucket_prefix(
            &perms, "prod", "alice/"
        ));
        assert!(has_unrestricted_allow_for_bucket_prefix(
            &perms,
            "prod",
            "alice/sub"
        ));
    }

    #[test]
    fn test_prefix_scoped_is_not_unrestricted_for_sibling_prefix() {
        // Policy grants alice's tree, user asks about bob's — must NOT
        // short-circuit as unrestricted.
        let perms = vec![Permission {
            id: 0,
            effect: "Allow".into(),
            actions: vec!["read".into()],
            resources: vec!["prod/alice/*".into()],
            conditions: None,
        }];
        assert!(!has_unrestricted_allow_for_bucket_prefix(
            &perms, "prod", "bob/"
        ));
    }

    #[test]
    fn test_deny_rule_does_not_claim_unrestricted() {
        // Bare Deny by itself never grants unrestricted access.
        let perms = vec![Permission {
            id: 0,
            effect: "Deny".into(),
            actions: vec!["read".into()],
            resources: vec!["*".into()],
            conditions: None,
        }];
        assert!(!has_unrestricted_allow_for_bucket_prefix(&perms, "x", ""));
    }

    #[test]
    fn test_condition_scoped_list_is_not_unrestricted() {
        let perms = vec![Permission {
            id: 0,
            effect: "Allow".into(),
            actions: vec!["list".into()],
            resources: vec!["prod".into()],
            conditions: Some(serde_json::json!({
                "StringLike": {
                    "s3:prefix": ["", "alice/"]
                }
            })),
        }];
        assert!(!has_unrestricted_allow_for_bucket_prefix(
            &perms, "prod", ""
        ));
        assert!(!has_unrestricted_allow_for_bucket_prefix(
            &perms, "prod", "alice/"
        ));
    }

    // === user_can_see_listed_key integration with AuthenticatedUser ===

    fn make_user(
        name: &str,
        resources: Vec<&str>,
        actions: Vec<&str>,
    ) -> super::super::AuthenticatedUser {
        let permissions = vec![Permission {
            id: 0,
            effect: "Allow".into(),
            actions: actions.iter().map(|s| s.to_string()).collect(),
            resources: resources.iter().map(|s| s.to_string()).collect(),
            conditions: None,
        }];
        super::super::AuthenticatedUser::new(name, "AKIA", permissions)
    }

    fn make_user_with_permissions(
        name: &str,
        permissions: Vec<Permission>,
    ) -> super::super::AuthenticatedUser {
        super::super::AuthenticatedUser::new(name, "AKIA", permissions)
    }

    /// A prefix-scoped delete grant may use DeleteObjects; the per-key check
    /// then keeps it inside its prefix. No delete grant on the bucket, or
    /// anonymous: refused at the gate.
    #[test]
    fn batch_delete_gate_admits_prefix_scoped_delete() {
        let ctx = Context::new();
        let alice = make_user("alice", vec!["prod/alice/*"], vec!["delete", "list"]);
        assert!(may_attempt_batch_delete(&alice, "prod", &ctx));
        assert!(alice.can_with_context(S3Action::Delete, "prod", "alice/x", &ctx));
        assert!(!alice.can_with_context(S3Action::Delete, "prod", "bob/x", &ctx));
        assert!(!may_attempt_batch_delete(&alice, "staging", &ctx));
        let reader = make_user("r", vec!["prod/*"], vec!["read", "list"]);
        assert!(!may_attempt_batch_delete(&reader, "prod", &ctx));
        let admin = make_user("a", vec!["*"], vec!["*"]);
        assert!(may_attempt_batch_delete(&admin, "prod", &ctx));
        let iam_style = make_user("i", vec!["prod/alice/*"], vec!["s3:DeleteObject"]);
        assert!(may_attempt_batch_delete(&iam_style, "prod", &ctx));
    }

    /// LIST filtering must honour an IP-conditioned Deny. The filter used
    /// the context-free `can()`, which skips every conditioned statement, so
    /// a caller outside the office still saw the denied keys (class 2).
    #[test]
    fn list_filter_honours_ip_conditioned_deny() {
        let user = make_user_with_permissions(
            "alice",
            vec![
                Permission {
                    id: 0,
                    effect: "Allow".into(),
                    actions: vec!["read".into(), "list".into()],
                    resources: vec!["prod/alice/*".into()],
                    conditions: None,
                },
                Permission {
                    id: 0,
                    effect: "Deny".into(),
                    actions: vec!["read".into(), "list".into()],
                    resources: vec!["prod/alice/secret/*".into()],
                    conditions: Some(serde_json::json!({
                        "NotIpAddress": {"aws:SourceIp": ["10.0.0.0/8"]}
                    })),
                },
            ],
        );
        let at = |ip: &str| {
            let mut ctx = Context::new();
            insert_source_ip(&mut ctx, Some(ip.parse().unwrap()));
            ctx
        };
        let (office, outside) = (at("10.1.2.3"), at("203.0.113.9"));
        assert!(user_can_see_listed_key(
            &user,
            "prod",
            "alice/secret/k",
            &office
        ));
        assert!(!user_can_see_listed_key(
            &user,
            "prod",
            "alice/secret/k",
            &outside
        ));
        assert!(user_can_see_listed_key(&user, "prod", "alice/k", &outside));
        assert!(user_can_see_common_prefix(
            &user,
            "prod",
            "alice/secret/",
            &office
        ));
        assert!(!user_can_see_common_prefix(
            &user,
            "prod",
            "alice/secret/",
            &outside
        ));
    }

    #[test]
    fn test_user_can_see_listed_key_unrestricted_user() {
        let user = make_user("alice", vec!["prod/*"], vec!["read", "list"]);
        assert!(user_can_see_listed_key(
            &user,
            "prod",
            "alice/file.txt",
            &Context::new()
        ));
        assert!(user_can_see_listed_key(
            &user,
            "prod",
            "anything/else.bin",
            &Context::new()
        ));
    }

    #[test]
    fn test_user_can_see_listed_key_prefix_scoped() {
        let user = make_user("alice", vec!["prod/alice/*"], vec!["read"]);
        assert!(user_can_see_listed_key(
            &user,
            "prod",
            "alice/file.txt",
            &Context::new()
        ));
        assert!(!user_can_see_listed_key(
            &user,
            "prod",
            "bob/file.txt",
            &Context::new()
        ));
        assert!(!user_can_see_listed_key(
            &user,
            "prod",
            "secret.bin",
            &Context::new()
        ));
    }

    #[test]
    fn test_user_can_see_listed_key_list_only() {
        // List-only permission should let the user see keys in listings
        // (they can't Read them, but they can discover them).
        let user = make_user("alice", vec!["prod/public/*"], vec!["list"]);
        assert!(user_can_see_listed_key(
            &user,
            "prod",
            "public/x.txt",
            &Context::new()
        ));
        assert!(!user_can_see_listed_key(
            &user,
            "prod",
            "private/x.txt",
            &Context::new()
        ));
    }

    #[test]
    fn test_user_cannot_see_keys_in_different_bucket() {
        let user = make_user("alice", vec!["prod/*"], vec!["read", "list"]);
        assert!(!user_can_see_listed_key(
            &user,
            "staging",
            "anything",
            &Context::new()
        ));
    }

    #[test]
    fn test_prefix_conditioned_list_does_not_leak_sibling_keys() {
        // Regression: the `$anonymous` public-prefix user for `releases/` carries
        // a key-scoped read grant (`bucket/releases/*`) plus a bucket-ARN list
        // grant gated by `StringLike s3:prefix: ["releases", "releases/*"]`. An
        // unauthenticated `?prefix=releases` request with no delimiter makes the
        // backend return every key that string-starts with "releases", including
        // a PRIVATE sibling `releases-internal/secret.txt`. Per-key evaluation
        // must hide the sibling while still showing real keys under `releases/`.
        let user = make_user_with_permissions(
            "$anonymous",
            vec![
                Permission {
                    id: 0,
                    effect: "Allow".into(),
                    actions: vec!["read".into()],
                    resources: vec!["downloads/releases/*".into()],
                    conditions: None,
                },
                Permission {
                    id: 0,
                    effect: "Allow".into(),
                    actions: vec!["list".into()],
                    resources: vec!["downloads/*".into()],
                    conditions: Some(serde_json::json!({
                        "StringLike": { "s3:prefix": ["releases", "releases/*"] }
                    })),
                },
            ],
        );
        // Legitimate keys under the public prefix stay visible.
        assert!(user_can_see_listed_key(
            &user,
            "downloads",
            "releases/v1.0/app.zip",
            &Context::new()
        ));
        assert!(user_can_see_listed_key(
            &user,
            "downloads",
            "releases",
            &Context::new()
        ));
        // Private siblings that merely share the prefix's name must NOT leak.
        assert!(!user_can_see_listed_key(
            &user,
            "downloads",
            "releases-internal/secret.txt",
            &Context::new()
        ));
        assert!(!user_can_see_listed_key(
            &user,
            "downloads",
            "releases-old.zip",
            &Context::new()
        ));
    }

    #[test]
    fn test_common_prefix_uses_s3_prefix_condition_context() {
        let user = make_user_with_permissions(
            "alice",
            vec![
                Permission {
                    id: 0,
                    effect: "Allow".into(),
                    actions: vec!["read".into()],
                    resources: vec!["beshu/ror/e2e_reports/*".into()],
                    conditions: None,
                },
                Permission {
                    id: 1,
                    effect: "Allow".into(),
                    actions: vec!["list".into()],
                    resources: vec!["beshu".into()],
                    conditions: Some(serde_json::json!({
                        "StringLike": {
                            "s3:prefix": ["", "ror/", "ror/builds/", "ror/e2e_reports/"]
                        }
                    })),
                },
            ],
        );

        assert!(user_can_see_common_prefix(
            &user,
            "beshu",
            "ror/",
            &Context::new()
        ));
        assert!(user_can_see_common_prefix(
            &user,
            "beshu",
            "ror/e2e_reports/",
            &Context::new()
        ));
        assert!(!user_can_see_common_prefix(
            &user,
            "beshu",
            "secret/",
            &Context::new()
        ));
    }

    // === Property-based tests ===

    fn random_action(i: usize) -> S3Action {
        match i % 5 {
            0 => S3Action::Read,
            1 => S3Action::Write,
            2 => S3Action::Delete,
            3 => S3Action::List,
            _ => S3Action::Admin,
        }
    }

    fn random_bucket(i: usize) -> &'static str {
        match i % 4 {
            0 => "alpha",
            1 => "beta",
            2 => "gamma",
            _ => "delta",
        }
    }

    fn random_key(i: usize) -> &'static str {
        match i % 5 {
            0 => "file.zip",
            1 => "builds/v1.zip",
            2 => "releases/latest.tar.gz",
            3 => "",
            _ => "deep/nested/path/file.bin",
        }
    }

    #[test]
    fn prop_deny_always_overrides_allow() {
        for i in 0..100 {
            let action = random_action(i);
            let bucket = random_bucket(i);
            let key = random_key(i);
            let action_str = action.as_str().to_string();

            let perms = vec![
                Permission {
                    id: 0,
                    effect: "Allow".into(),
                    actions: vec!["*".into()],
                    resources: vec!["*".into()],
                    conditions: None,
                },
                Permission {
                    id: 1,
                    effect: "Allow".into(),
                    actions: vec![action_str.clone()],
                    resources: vec![format!("{}/*", bucket)],
                    conditions: None,
                },
                Permission {
                    id: 2,
                    effect: "Deny".into(),
                    actions: vec!["*".into()],
                    resources: vec!["*".into()],
                    conditions: None,
                },
            ];

            assert!(
                !evaluate(&perms, action, bucket, key),
                "Deny * should override Allow * for action={:?} bucket={} key={}",
                action_str,
                bucket,
                key
            );
        }
    }

    #[test]
    fn prop_no_matching_rule_means_deny() {
        for i in 0..100 {
            let action = random_action(i);
            let bucket = random_bucket(i);
            let key = random_key(i);

            let perms = vec![Permission {
                id: 0,
                effect: "Allow".into(),
                actions: vec!["read".into()],
                resources: vec!["nonexistent-bucket/*".into()],
                conditions: None,
            }];

            if action.as_str() != "read" || bucket != "nonexistent-bucket" {
                assert!(
                    !evaluate(&perms, action, bucket, key),
                    "Non-matching rule should deny: action={} bucket={} key={}",
                    action.as_str(),
                    bucket,
                    key
                );
            }
        }
    }

    #[test]
    fn prop_wildcard_allow_permits_everything_without_deny() {
        let perms = vec![Permission {
            id: 0,
            effect: "Allow".into(),
            actions: vec!["*".into()],
            resources: vec!["*".into()],
            conditions: None,
        }];

        for i in 0..100 {
            let action = random_action(i);
            let bucket = random_bucket(i);
            let key = random_key(i);

            assert!(
                evaluate(&perms, action, bucket, key),
                "Allow * should permit action={} bucket={} key={}",
                action.as_str(),
                bucket,
                key
            );
        }
    }

    #[test]
    fn prop_specific_deny_only_blocks_matching_action() {
        for i in 0..100 {
            let action = random_action(i);
            let bucket = random_bucket(i);
            let key = random_key(i);

            let perms = vec![
                Permission {
                    id: 0,
                    effect: "Allow".into(),
                    actions: vec!["*".into()],
                    resources: vec!["*".into()],
                    conditions: None,
                },
                Permission {
                    id: 1,
                    effect: "Deny".into(),
                    actions: vec!["delete".into()],
                    resources: vec!["*".into()],
                    conditions: None,
                },
            ];

            let result = evaluate(&perms, action, bucket, key);

            if action.as_str() == "delete" {
                assert!(
                    !result,
                    "Deny delete should block delete on {}/{}",
                    bucket, key
                );
            } else {
                assert!(
                    result,
                    "Deny delete should NOT block {} on {}/{}",
                    action.as_str(),
                    bucket,
                    key
                );
            }
        }
    }

    #[test]
    fn prop_resource_scoping_respected() {
        let perms = vec![Permission {
            id: 0,
            effect: "Allow".into(),
            actions: vec!["*".into()],
            resources: vec!["alpha/*".into()],
            conditions: None,
        }];

        for i in 0..100 {
            let action = random_action(i);
            let key = random_key(i);

            assert!(
                evaluate(&perms, action, "alpha", key),
                "Should allow {} on alpha/{}",
                action.as_str(),
                key
            );

            for other_bucket in &["beta", "gamma", "delta"] {
                if !key.is_empty() {
                    assert!(
                        !evaluate(&perms, action, other_bucket, key),
                        "Should deny {} on {}/{}",
                        action.as_str(),
                        other_bucket,
                        key
                    );
                }
            }
        }
    }

    // === Validation tests ===

    #[test]
    fn test_validate_valid_permissions() {
        let perms = vec![
            Permission {
                id: 0,
                effect: "Allow".into(),
                actions: vec!["read".into(), "list".into()],
                resources: vec!["bucket/*".into()],
                conditions: None,
            },
            Permission {
                id: 0,
                effect: "Deny".into(),
                actions: vec!["delete".into()],
                resources: vec!["*".into()],
                conditions: None,
            },
        ];
        assert!(validate_permissions(&perms).is_ok());
    }

    #[test]
    fn test_validate_empty_permissions_ok() {
        assert!(validate_permissions(&[]).is_ok());
    }

    #[test]
    fn test_validate_rejects_invalid_effect() {
        let perms = vec![Permission {
            id: 0,
            effect: "Maybe".into(),
            actions: vec!["read".into()],
            resources: vec!["*".into()],
            conditions: None,
        }];
        let err = validate_permissions(&perms).unwrap_err();
        assert!(err.contains("effect"), "error: {}", err);
    }

    #[test]
    fn test_validate_rejects_invalid_action() {
        let perms = vec![Permission {
            id: 0,
            effect: "Allow".into(),
            actions: vec!["readwrite".into()],
            resources: vec!["*".into()],
            conditions: None,
        }];
        let err = validate_permissions(&perms).unwrap_err();
        assert!(err.contains("invalid action"), "error: {}", err);
    }

    #[test]
    fn test_validate_rejects_empty_actions() {
        let perms = vec![Permission {
            id: 0,
            effect: "Allow".into(),
            actions: vec![],
            resources: vec!["*".into()],
            conditions: None,
        }];
        let err = validate_permissions(&perms).unwrap_err();
        assert!(err.contains("actions must not be empty"), "error: {}", err);
    }

    #[test]
    fn test_validate_rejects_empty_resources() {
        let perms = vec![Permission {
            id: 0,
            effect: "Allow".into(),
            actions: vec!["read".into()],
            resources: vec![],
            conditions: None,
        }];
        let err = validate_permissions(&perms).unwrap_err();
        assert!(
            err.contains("resources must not be empty"),
            "error: {}",
            err
        );
    }

    #[test]
    fn test_validate_rejects_mid_wildcard() {
        let perms = vec![Permission {
            id: 0,
            effect: "Allow".into(),
            actions: vec!["read".into()],
            resources: vec!["bucket/*/files".into()],
            conditions: None,
        }];
        let err = validate_permissions(&perms).unwrap_err();
        assert!(err.contains("invalid position"), "error: {}", err);
    }

    #[test]
    fn test_validate_rejects_double_wildcard() {
        let perms = vec![Permission {
            id: 0,
            effect: "Allow".into(),
            actions: vec!["read".into()],
            resources: vec!["bucket/*.*".into()],
            conditions: None,
        }];
        let err = validate_permissions(&perms).unwrap_err();
        assert!(err.contains("invalid position"), "error: {}", err);
    }

    /// An S3 key may hold spaces, so a resource can name one: `bucket/my
    /// docs/*` validates and matches `my docs/a.txt`. Control characters
    /// (tab, newline, NUL) stay refused.
    #[test]
    fn test_validate_accepts_a_space_in_a_resource_and_refuses_control_characters() {
        let perm = |res: &str| {
            vec![Permission {
                id: 0,
                effect: "Allow".into(),
                actions: vec!["read".into()],
                resources: vec![res.into()],
                conditions: None,
            }]
        };
        for ok in ["bucket/my docs/*", "bucket /prefix/*", "bucket/ lead/*"] {
            assert!(
                validate_permissions(&perm(ok)).is_ok(),
                "{ok:?} must validate"
            );
        }
        for bad in [
            "bucket/a\tb/*",
            "bucket/a\nb/*",
            "bucket/a\0b/*",
            "bucket/a\u{a0}b/*",
            "bucket/a\u{2003}b/*",
        ] {
            let err = validate_permissions(&perm(bad)).unwrap_err();
            assert!(err.contains("control characters"), "{bad:?}: {err}");
        }
        let allow = perm("bucket/my docs/*");
        assert!(evaluate(&allow, S3Action::Read, "bucket", "my docs/a.txt"));
        assert!(!evaluate(&allow, S3Action::Read, "bucket", "my-docs/a.txt"));
        let mut deny = perm("bucket/my docs/*");
        deny[0].effect = "Deny".into();
        let both = [perm("*")[0].clone(), deny[0].clone()];
        assert!(
            !evaluate(&both, S3Action::Read, "bucket", "my docs/a.txt"),
            "a Deny names the prefix too"
        );
    }

    #[test]
    fn test_validate_accepts_valid_patterns() {
        for pattern in &["*", "bucket/*", "bucket/prefix/*", "bucket/exact.txt"] {
            let perms = vec![Permission {
                id: 0,
                effect: "Allow".into(),
                actions: vec!["read".into()],
                resources: vec![pattern.to_string()],
                conditions: None,
            }];
            assert!(
                validate_permissions(&perms).is_ok(),
                "pattern '{}' should be valid",
                pattern
            );
        }
    }

    #[test]
    fn test_validate_accepts_known_template_variables() {
        let perms = vec![Permission {
            id: 0,
            effect: "Allow".into(),
            actions: vec!["read".into(), "list".into()],
            resources: vec!["bucket/home/${iam:username}/*".into()],
            conditions: Some(serde_json::json!({
                "StringLike": {
                    "s3:prefix": ["home/${iam:username}/*", "keys/${iam:access_key_id}/*"]
                }
            })),
        }];

        assert!(validate_permissions(&perms).is_ok());
    }

    #[test]
    fn test_validate_rejects_unknown_template_variables() {
        let perms = vec![Permission {
            id: 0,
            effect: "Allow".into(),
            actions: vec!["read".into()],
            resources: vec!["bucket/home/${email}/*".into()],
            conditions: None,
        }];

        let err = validate_permissions(&perms).unwrap_err();
        assert!(err.contains("unknown template variable"), "error: {err}");
    }

    #[test]
    fn test_validate_rejects_unknown_template_variables_in_conditions() {
        let perms = vec![Permission {
            id: 0,
            effect: "Allow".into(),
            actions: vec!["list".into()],
            resources: vec!["bucket".into()],
            conditions: Some(serde_json::json!({
                "StringLike": {
                    "s3:prefix": ["home/${iam:username}/*", "home/${email}/*"]
                }
            })),
        }];

        let err = validate_permissions(&perms).unwrap_err();
        assert!(err.contains("unknown template variable"), "error: {err}");
    }

    #[test]
    fn test_validate_rejects_unparseable_condition_block() {
        // A condition that is valid JSON but not a valid iam-rs ConditionBlock
        // (operator maps to a string, not a key→value object) must be rejected
        // at config time so a Deny can never silently broaden at runtime.
        let perms = vec![Permission {
            id: 0,
            effect: "Deny".into(),
            actions: vec!["delete".into()],
            resources: vec!["*".into()],
            conditions: Some(serde_json::json!({"StringLike": "not-an-object"})),
        }];
        let err = validate_permissions(&perms).unwrap_err();
        assert!(
            err.contains("condition could not be parsed"),
            "error: {err}"
        );
    }

    #[test]
    fn an_unparseable_deny_condition_fails_closed() {
        // Stored data that slipped past validation (an older peer, a legacy
        // row): a Deny whose condition the proxy cannot evaluate applies
        // WITHOUT the condition (review B5). Dropping it, as before, failed
        // open: the access it was meant to deny went through.
        let allow = Permission {
            id: 0,
            effect: "Allow".into(),
            actions: vec!["*".into()],
            resources: vec!["*".into()],
            conditions: None,
        };
        let bad_deny = Permission {
            id: 1,
            effect: "Deny".into(),
            actions: vec!["delete".into()],
            resources: vec!["*".into()],
            conditions: Some(serde_json::json!({"StringLike": "not-an-object"})),
        };
        let policies: Vec<IAMPolicy> = [allow, bad_deny]
            .iter()
            .map(permission_to_iam_policy)
            .collect();
        let can = |action| evaluate_iam(&policies, action, "bucket", "key", &Default::default());
        assert!(!can(S3Action::Delete), "the unevaluable Deny did not apply");
        assert!(can(S3Action::Read), "the Deny covers delete only");
    }

    /// Names with ordinary punctuation go in verbatim, because authorization
    /// matches the DECODED key: an OAuth user `dana@corp.com` must reach
    /// `home/dana@corp.com/`.
    #[test]
    fn test_expand_permission_templates_keeps_plain_punctuation_verbatim() {
        let perm = vec![Permission {
            id: 0,
            effect: "Allow".into(),
            actions: vec!["read".into()],
            resources: vec!["bucket/home/${iam:username}/*".into()],
            conditions: Some(serde_json::json!({
                "StringLike": { "s3:prefix": ["home/${iam:username}/*"] }
            })),
        }];
        let expanded = expand_permission_templates(&perm, "dana@corp.com", "AK").unwrap();
        assert_eq!(expanded[0].resources, vec!["bucket/home/dana@corp.com/*"]);
        assert_eq!(
            expanded[0].conditions,
            Some(serde_json::json!({
                "StringLike": { "s3:prefix": ["home/dana@corp.com/*"] }
            }))
        );
        let expanded = expand_permission_templates(&perm, "Dana Smith", "AK").unwrap();
        assert_eq!(expanded[0].resources, vec!["bucket/home/Dana Smith/*"]);

        let read_perm = vec![Permission {
            conditions: None,
            ..perm[0].clone()
        }];
        let expanded = expand_permission_templates(&read_perm, "dana@corp.com", "AK").unwrap();
        let user = crate::iam::AuthenticatedUser::new("dana@corp.com", "AK", expanded);
        assert!(user.can(S3Action::Read, "bucket", "home/dana@corp.com/f.txt"));
        assert!(!user.can(S3Action::Read, "bucket", "home/other/f.txt"));
    }

    /// A name holding a pattern metacharacter cannot be inserted into a
    /// template: it could either widen an Allow (`*`, `/`) or, escaped, never
    /// match and so disable a Deny. Expansion fails (the index then denies
    /// the user everything); a permission WITHOUT a template is unaffected.
    #[test]
    fn test_expand_permission_templates_refuses_metacharacter_identities() {
        let templated = vec![Permission {
            id: 0,
            effect: "Deny".into(),
            actions: vec!["read".into()],
            resources: vec!["bucket/private/${iam:username}/*".into()],
            conditions: None,
        }];
        for name in [
            "a*",
            "q?",
            "a/b",
            "svc$x",
            "x{y}",
            "50%off",
            "x${iam:username}",
            ".",
            "..",
            "",
        ] {
            assert!(
                expand_permission_templates(&templated, name, "AK").is_err(),
                "{name:?} must not expand"
            );
        }
        assert!(expand_permission_templates(&templated, "bob", "AK/STAR*").is_ok());
        let keyed = vec![Permission {
            resources: vec!["bucket/keys/${iam:access_key_id}/*".into()],
            ..templated[0].clone()
        }];
        assert!(expand_permission_templates(&keyed, "bob", "AK/STAR*").is_err());
        let plain = vec![Permission {
            resources: vec!["bucket/*".into()],
            ..templated[0].clone()
        }];
        assert!(expand_permission_templates(&plain, "a*", "AK").is_ok());
    }

    // === visible_key_prefixes (review S12) ===

    fn allow(resources: &[&str], conditions: Option<serde_json::Value>) -> Permission {
        Permission {
            id: 0,
            effect: "Allow".into(),
            actions: vec!["read".into(), "list".into()],
            resources: resources.iter().map(|s| s.to_string()).collect(),
            conditions,
        }
    }

    #[test]
    fn visible_prefixes_follow_the_allow_resources() {
        let user = make_user_with_permissions(
            "u",
            vec![
                allow(&["b/d/a/*", "b/d/z/*", "other/x/*"], None),
                allow(&["b/d/a/deep/*", "b/exact.txt", "b/q?x/*"], None),
            ],
        );
        assert_eq!(
            visible_key_prefixes(&user, "b"),
            vec!["d/a/", "d/z/", "exact.txt", "q"]
        );
        assert!(visible_key_prefixes(&user, "nothing").is_empty());
    }

    #[test]
    fn visible_prefixes_widen_to_the_bucket_when_the_policy_does() {
        for res in [
            "*",
            "b",
            "b/*",
            "arn:aws:s3:::b/*",
            "b*",
            "b/${iam:username}/*",
        ] {
            let user = make_user_with_permissions("u", vec![allow(&[res, "b/x/*"], None)]);
            assert_eq!(visible_key_prefixes(&user, "b"), vec![""], "{res}");
        }
        // A wildcard in another bucket's name never reaches this bucket.
        let user = make_user_with_permissions("u", vec![allow(&["c*"], None)]);
        assert!(visible_key_prefixes(&user, "b").is_empty());
    }

    /// The public-prefix reader lists the bucket ARN under an `s3:prefix`
    /// condition: the condition, not the bucket-wide resource, bounds it.
    #[test]
    fn visible_prefixes_use_the_s3_prefix_condition() {
        let user = crate::admission::grant::build_anonymous_user("b", &["rel/".to_string()], None);
        assert_eq!(visible_key_prefixes(&user, "b"), vec!["rel"]);
        let user = make_user_with_permissions(
            "u",
            vec![allow(
                &["b"],
                Some(serde_json::json!({"StringEquals": {"s3:prefix": ["x/y", "z"]}})),
            )],
        );
        assert_eq!(visible_key_prefixes(&user, "b"), vec!["x/y", "z"]);
        // An operator we do not model keeps the resource bound (superset).
        let user = make_user_with_permissions(
            "u",
            vec![allow(
                &["b/*"],
                Some(serde_json::json!({"StringLikeIfExists": {"s3:prefix": ["x/*"]}})),
            )],
        );
        assert_eq!(visible_key_prefixes(&user, "b"), vec![""]);
    }

    proptest::proptest! {
        /// A Deny that covers listing a key hides it, whatever Allow grants
        /// the listing; and the derived scan prefixes still hold every key
        /// that stays visible (the soundness property below, with Denies).
        #[test]
        fn a_key_under_a_list_deny_is_never_listed(
            key in "[ab/.]{1,6}",
            allows in proptest::collection::vec("[ab/]{0,3}", 1..3),
            denies in proptest::collection::vec(("[ab/]{0,3}", 0u8..3, proptest::arbitrary::any::<bool>()), 1..3),
        ) {
            let mut perms: Vec<Permission> = allows
                .iter()
                .map(|lit| allow(&[&format!("b/{lit}*"), "b"], None))
                .collect();
            for (lit, actions, wildcard) in &denies {
                let actions: Vec<String> = match actions {
                    0 => vec!["list".into()],
                    1 => vec!["read".into(), "list".into()],
                    _ => vec!["*".into()],
                };
                let resource = if *wildcard { format!("b/{lit}*") } else { format!("b/{lit}") };
                perms.push(Permission {
                    id: 0,
                    effect: "Deny".into(),
                    actions,
                    resources: vec![resource],
                    conditions: None,
                });
            }
            let user = make_user_with_permissions("u", perms);
            let visible = user_can_see_listed_key(&user, "b", &key, &Context::new());
            for (lit, _, wildcard) in &denies {
                let covered = if *wildcard { key.starts_with(lit.as_str()) } else { key == *lit };
                if covered {
                    proptest::prop_assert!(!visible, "{key} listed despite a Deny on b/{lit}");
                }
            }
            if visible {
                let prefixes = visible_key_prefixes(&user, "b");
                proptest::prop_assert!(prefixes.iter().any(|p| key.starts_with(p.as_str())));
            }
        }

        /// Soundness: every key the LIST filter lets through lies under one
        /// of the derived prefixes. A miss would hide a visible key.
        #[test]
        fn every_listable_key_is_under_a_visible_prefix(
            key in "[ab/]{1,6}",
            lits in proptest::collection::vec("[ab/]{0,4}", 1..4),
            shapes in proptest::collection::vec(0u8..5, 1..4),
        ) {
            let perms: Vec<Permission> = lits
                .iter()
                .zip(shapes.iter().cycle())
                .map(|(lit, shape)| match shape {
                    0 => allow(&[&format!("b/{lit}*")], None),
                    1 => allow(&[&format!("b/{lit}")], None),
                    2 => allow(&[&format!("b/{lit}?b*")], None),
                    3 => allow(
                        &["b/*"],
                        Some(serde_json::json!({"StringLike": {"s3:prefix": [format!("{lit}*")]}})),
                    ),
                    _ => allow(
                        &["b"],
                        Some(serde_json::json!({"StringEquals": {"s3:prefix": [lit.clone()]}})),
                    ),
                })
                .collect();
            let user = make_user_with_permissions("u", perms);
            let visible = visible_key_prefixes(&user, "b");
            if user_can_see_listed_key(&user, "b", &key, &Context::new()) {
                proptest::prop_assert!(
                    visible.iter().any(|p| key.starts_with(p.as_str())),
                    "{key} visible but not under {visible:?}"
                );
            }
        }
    }

    /// #120: the delta facts of a folder go only to a reader of the whole
    /// folder. Truth table.
    #[test]
    fn can_read_whole_prefix_truth_table() {
        let cases: &[(&[Permission], &str, bool, &str)] = &[
            (&[p("Allow", &["*"], &["*"])], "a/", true, "admin"),
            (
                &[p("Allow", &["read"], &["b/*"])],
                "a/",
                true,
                "bucket read",
            ),
            (
                &[p("Allow", &["read"], &["b/a/*"])],
                "a/",
                true,
                "folder read",
            ),
            (
                &[p("Allow", &["read"], &["b/a*"])],
                "a/",
                true,
                "wider pattern",
            ),
            (
                &[p("Allow", &["read"], &["arn:aws:s3:::b/*"])],
                "a/",
                true,
                "ARN form",
            ),
            (
                &[p("Allow", &["read"], &["b/a/mine*"])],
                "a/",
                false,
                "narrower grant",
            ),
            (
                &[p("Allow", &["read"], &["b/a/"])],
                "a/",
                false,
                "folder marker only",
            ),
            (
                &[p("Allow", &["read"], &["b"])],
                "a/",
                false,
                "bucket ARN only",
            ),
            (
                &[p("Allow", &["write"], &["b/*"])],
                "a/",
                false,
                "write only",
            ),
            (&[p("Allow", &["list"], &["b/*"])], "a/", false, "list only"),
            (
                &[p("Allow", &["read"], &["c/*"])],
                "a/",
                false,
                "other bucket",
            ),
            (&[p("Allow", &["read"], &["b/*"])], "", true, "root folder"),
            (
                &[p("Allow", &["read"], &["b/a/*"])],
                "",
                false,
                "root needs the bucket",
            ),
            (
                &[
                    p("Allow", &["read"], &["b/*"]),
                    p("Deny", &["read"], &["b/a/secret*"]),
                ],
                "a/",
                false,
                "a deny under the folder",
            ),
            (
                &[p("Allow", &["read"], &["b/*"]), p("Deny", &["*"], &["b/*"])],
                "a/",
                false,
                "a deny over the folder",
            ),
            (
                &[
                    p("Allow", &["read"], &["b/*"]),
                    p("Deny", &["read"], &["b/c/*"]),
                ],
                "a/",
                true,
                "a deny elsewhere",
            ),
            (
                &[
                    p("Allow", &["read"], &["b/*"]),
                    p("Deny", &["write"], &["b/a/*"]),
                ],
                "a/",
                true,
                "a write deny",
            ),
            (
                &[with_cond(
                    p("Allow", &["read"], &["b/*"]),
                    serde_json::json!({"IpAddress": {"aws:SourceIp": "10.0.0.0/8"}}),
                )],
                "a/",
                false,
                "a conditioned allow",
            ),
        ];
        for (perms, prefix, want, why) in cases {
            assert_eq!(can_read_whole_prefix(perms, "b", prefix), *want, "{why}");
        }
    }

    proptest::proptest! {
        #![proptest_config(proptest::prelude::ProptestConfig::with_cases(512))]
        /// Soundness: when the predicate says "whole folder", every key
        /// under the folder is readable.
        #[test]
        fn a_whole_prefix_reader_reads_every_key_under_it(
            allows in proptest::collection::vec(
                (proptest::sample::select(A9_ACTIONS), proptest::sample::select(A9_ALLOW)),
                1..4),
            denies in proptest::collection::vec(
                (proptest::sample::select(A9_ACTIONS), proptest::sample::select(A9_DENY)),
                0..3),
            prefix in proptest::sample::select(&["", "a/", "a/b/", "c/"][..]),
        ) {
            let mut perms: Vec<Permission> =
                allows.iter().map(|(a, r)| p("Allow", a, &[r])).collect();
            perms.extend(denies.iter().map(|(a, r)| p("Deny", a, &[r])));
            if can_read_whole_prefix(&perms, "b", prefix) {
                for key in A9_KEYS.iter().filter(|k| k.starts_with(prefix)) {
                    proptest::prop_assert!(
                        evaluate(&perms, S3Action::Read, "b", key),
                        "{key} under {prefix} is not readable: {perms:?}"
                    );
                }
            }
        }
    }
}

/// Review B5 (+ B028/B075 gaps): one rule decides whether iam-rs can
/// evaluate a condition as written; save refuses it, the build contains it.
#[cfg(test)]
mod review_b5_tests {
    use super::*;

    fn perm(
        effect: &str,
        actions: &[&str],
        resources: &[&str],
        cond: Option<serde_json::Value>,
    ) -> Permission {
        Permission {
            id: 0,
            effect: effect.into(),
            actions: actions.iter().map(|s| s.to_string()).collect(),
            resources: resources.iter().map(|s| s.to_string()).collect(),
            conditions: cond,
        }
    }

    #[test]
    fn validate_refuses_values_iam_rs_cannot_read() {
        let bad = [
            serde_json::json!({"Null": {"aws:SourceIp": "yes"}}),
            serde_json::json!({"Null": {"aws:SourceIp": 1}}),
            serde_json::json!({"ForAllValues:StringLike": {"s3:prefix": "home/*"}}),
            serde_json::json!({"ForAllValues:StringEquals": {"aws:Tags": "a"}}),
            serde_json::json!({"StringNotEquals": {"s3:max-keys": "5"}}),
            serde_json::json!({"StringEquals": {"s3:prefix": 5}}),
            serde_json::json!({"DateLessThan": {"aws:CurrentTime": "soon"}}),
            // A key the proxy does not set never has a value.
            serde_json::json!({"DateLessThan": {"aws:CurrentTime": 1700000000}}),
            serde_json::json!({"ArnLike": {"aws:SourceArn": 5}}),
            serde_json::json!({"StringEqualsIfExists": {"s3:prefix": 5}}),
            serde_json::json!({"StringLike": {"s3:prefix": []}}),
            serde_json::json!({"IpAddress": {"s3:prefix": "10.0.0.0/8"}}),
            serde_json::json!({"NumericLessThan": {"s3:prefix": "5"}}),
            serde_json::json!({"ForAllValues:StringNotLike": {"s3:prefix": ["a/*", "b/*"]}}),
            serde_json::json!({"ForAnyValue:StringNotLike": {"s3:prefix": ["a/*", "b/*"]}}),
        ];
        for c in bad {
            let r = validate_permissions(&[perm("Allow", &["read"], &["b/*"], Some(c.clone()))]);
            assert!(r.is_err(), "validation accepted {c}");
        }
        // The shapes that work stay accepted.
        let good = [
            serde_json::json!({"Null": {"aws:SourceIp": false}}),
            serde_json::json!({"Null": {"aws:SourceIp": "true"}}),
            serde_json::json!({"Null": {"aws:SourceIp": ["true"]}}),
            serde_json::json!({"ForAllValues:StringNotLike": {"s3:prefix": "a/*"}}),
            serde_json::json!({"ForAnyValue:StringLike": {"s3:prefix": "a/*"}}),
            serde_json::json!({"StringLike": {"s3:prefix": ["a/*", "b/*"]}}),
            serde_json::json!({"StringLike": {"s3:prefix": "home/${iam:username}/*"}}),
            serde_json::json!({"NotIpAddress": {"aws:SourceIp": "10.0.0.0/8"}}),
            serde_json::json!({"NumericLessThan": {"s3:max-keys": "100"}}),
        ];
        for c in good {
            let r = validate_permissions(&[perm("Allow", &["read"], &["b/*"], Some(c.clone()))]);
            assert!(r.is_ok(), "validation refused {c}: {r:?}");
        }
    }

    /// One Allow whose condition iam-rs cannot read errs every evaluation it
    /// reaches, which took the user's OTHER grants with it.
    #[test]
    fn a_bad_allow_does_not_disable_the_other_grants() {
        let perms = [
            perm("Allow", &["read"], &["b/*"], None),
            perm(
                "Allow",
                &["read"],
                &["b/x/*"],
                Some(serde_json::json!({"Null": {"aws:SourceIp": "true"}})),
            ),
        ];
        let policies: Vec<IAMPolicy> = perms.iter().map(permission_to_iam_policy).collect();
        assert!(
            evaluate_iam(&policies, S3Action::Read, "b", "x/k", &Context::new()),
            "the plain Allow on b/* stopped working"
        );
    }

    const OPS: &[&str] = &[
        "StringEquals",
        "StringNotEquals",
        "StringEqualsIgnoreCase",
        "StringNotEqualsIgnoreCase",
        "StringLike",
        "StringNotLike",
        "NumericEquals",
        "NumericNotEquals",
        "NumericLessThan",
        "NumericLessThanEquals",
        "NumericGreaterThan",
        "NumericGreaterThanEquals",
        "DateEquals",
        "DateNotEquals",
        "DateLessThan",
        "DateLessThanEquals",
        "DateGreaterThan",
        "DateGreaterThanEquals",
        "Bool",
        "BinaryEquals",
        "IpAddress",
        "NotIpAddress",
        "ArnEquals",
        "ArnLike",
        "ArnNotEquals",
        "ArnNotLike",
        "Null",
    ];
    const KEYS: &[&str] = &[
        "aws:SourceIp",
        "s3:prefix",
        "s3:delimiter",
        "s3:max-keys",
        "aws:CurrentTime",
    ];
    const TEXTS: &[&str] = &[
        "10.0.0.0/8",
        "10.1.2.3",
        "2020-01-01T00:00:00Z",
        "photos/*",
        "true",
        "5",
        "x",
        "",
        "arn:aws:s3:::b",
        "home/${iam:username}/*",
    ];

    fn condition_value() -> impl proptest::strategy::Strategy<Value = serde_json::Value> {
        use proptest::prelude::*;
        let text = proptest::sample::select(TEXTS).prop_map(|t| serde_json::json!(t));
        prop_oneof![
            any::<bool>().prop_map(|b| serde_json::json!(b)),
            (-5i64..500).prop_map(|n| serde_json::json!(n)),
            text,
            proptest::collection::vec(proptest::sample::select(TEXTS), 0..3)
                .prop_map(|v| serde_json::json!(v)),
        ]
    }

    proptest::proptest! {
        #![proptest_config(proptest::prelude::ProptestConfig::with_cases(768))]
        /// Review B5 guard: whatever condition a stored rule carries, the
        /// policy the proxy builds from it never makes iam-rs fail an
        /// evaluation (an Err denies the user's OTHER grants too).
        #[test]
        fn a_built_rule_never_fails_evaluation(
            op in proptest::sample::select(OPS),
            qualifier in proptest::sample::select(&["", "ForAllValues:", "ForAnyValue:"][..]),
            if_exists in proptest::prelude::any::<bool>(),
            key in proptest::sample::select(KEYS),
            value in condition_value(),
            deny in proptest::prelude::any::<bool>(),
            prefix in "[a-z/]{0,6}",
        ) {
            let name = format!("{qualifier}{op}{}", if if_exists { "IfExists" } else { "" });
            let cond = serde_json::json!({ name: { key: value } });
            let rule = perm(if deny { "Deny" } else { "Allow" }, &["read", "list"], &["b/*"], Some(cond.clone()));
            let policies = vec![permission_to_iam_policy(&rule)];
            let mut get = Context::new();
            insert_source_ip(&mut get, Some("10.1.2.3".parse().unwrap()));
            let mut list = get.clone();
            list.insert("s3:prefix".to_string(), iam_rs::ContextValue::String(prefix.clone()));
            list.insert("s3:delimiter".to_string(), iam_rs::ContextValue::String("/".into()));
            list.insert("s3:max-keys".to_string(), iam_rs::ContextValue::Number(100.0));
            for (action, ctx) in [
                (S3Action::Read, &get),
                (S3Action::List, &list),
                (S3Action::Read, &Context::new()),
            ] {
                let (request, evaluator, _) =
                    build_iam_evaluator(&policies, action, "b", "k", ctx).unwrap();
                proptest::prop_assert!(
                    evaluator.evaluate(&request).is_ok(),
                    "{cond} errs on {action:?}"
                );
            }
        }
    }

    /// The class of the proptest above, walked whole: every operator (with
    /// each set qualifier, with and without `IfExists`) on every key the
    /// proptest draws, with each value shape it draws (a bool, a number,
    /// each text, each pair of texts). A condition that the save-time rule
    /// accepts never errs an evaluation, whether the request carries the
    /// key or not.
    #[test]
    fn an_accepted_condition_never_errs_on_any_request() {
        let mut values: Vec<serde_json::Value> = [true, false]
            .into_iter()
            .map(|b| serde_json::json!(b))
            .chain([-1i64, 5, 100].into_iter().map(|n| serde_json::json!(n)))
            .chain(TEXTS.iter().map(|t| serde_json::json!(t)))
            .collect();
        for a in TEXTS {
            for b in TEXTS {
                values.push(serde_json::json!([a, b]));
            }
        }
        let mut get = Context::new();
        insert_source_ip(&mut get, Some("10.1.2.3".parse().unwrap()));
        let mut list = get.clone();
        list.insert(
            "s3:prefix".to_string(),
            iam_rs::ContextValue::String("a/b".into()),
        );
        list.insert(
            "s3:delimiter".to_string(),
            iam_rs::ContextValue::String("/".into()),
        );
        list.insert(
            "s3:max-keys".to_string(),
            iam_rs::ContextValue::Number(100.0),
        );
        let requests = [
            (S3Action::Read, get),
            (S3Action::List, list),
            (S3Action::Read, Context::new()),
        ];
        let mut accepted = 0;
        for op in OPS {
            for qualifier in ["", "ForAllValues:", "ForAnyValue:"] {
                for suffix in ["", "IfExists"] {
                    let name = format!("{qualifier}{op}{suffix}");
                    for key in KEYS {
                        for value in &values {
                            let cond = serde_json::json!({ name.as_str(): { *key: value } });
                            if parse_conditions(&IAMEffect::Allow, &cond).is_err() {
                                continue;
                            }
                            accepted += 1;
                            let rule =
                                perm("Allow", &["read", "list"], &["b/*"], Some(cond.clone()));
                            let policies = vec![permission_to_iam_policy(&rule)];
                            for (action, ctx) in &requests {
                                let (request, evaluator, _) =
                                    build_iam_evaluator(&policies, *action, "b", "k", ctx).unwrap();
                                assert!(
                                    evaluator.evaluate(&request).is_ok(),
                                    "{cond} errs on {action:?}"
                                );
                            }
                        }
                    }
                }
            }
        }
        assert!(accepted > 1000, "only {accepted} conditions accepted");
    }

    /// A Deny whose condition iam-rs cannot read applies without it, every
    /// time (it denied at random in a multi-condition block: iam-rs walks a
    /// HashMap).
    #[test]
    fn an_unevaluable_deny_applies_without_its_condition() {
        for _ in 0..50 {
            let perms = [
                perm("Allow", &["read"], &["b/*"], None),
                perm(
                    "Deny",
                    &["read"],
                    &["b/*"],
                    Some(serde_json::json!({
                        "StringLike": {"s3:prefix": "zzz*"},
                        "IpAddress": {"aws:SourceIp": "10.0.0.0/33"}
                    })),
                ),
            ];
            let policies: Vec<IAMPolicy> = perms.iter().map(permission_to_iam_policy).collect();
            assert!(
                !evaluate_iam(&policies, S3Action::Read, "b", "k", &Context::new()),
                "an unevaluable Deny let the read through"
            );
        }
    }

    /// Every operator of iam-rs 0.15.4 (`core/operator.rs`, 75 variants),
    /// from the grid of families, set qualifiers and `IfExists`.
    fn every_operator() -> Vec<(String, iam_rs::IAMOperator)> {
        let mut out = Vec::new();
        for op in OPS {
            for qualifier in ["", "ForAllValues:", "ForAnyValue:"] {
                for suffix in ["", "IfExists"] {
                    let name = format!("{qualifier}{op}{suffix}");
                    if let Ok(parsed) = name.parse::<iam_rs::IAMOperator>() {
                        out.push((name, parsed));
                    }
                }
            }
        }
        out
    }

    /// Option B truth table: effect × key × every operator. The oracle is
    /// the operator's name ("Not" = negated, "For" = set-qualified), not the
    /// iam-rs predicates.
    #[test]
    fn option_b_flags_exactly_a_negated_list_key_condition_in_an_allow() {
        let ops = every_operator();
        assert_eq!(ops.len(), 75, "the grid misses an iam-rs operator");
        assert_eq!(ops.iter().filter(|(n, _)| n.contains("Not")).count(), 26);
        let keys = [
            ("s3:prefix", true),
            ("S3:Prefix", true),
            ("s3:delimiter", true),
            ("s3:max-keys", true),
            ("S3:MAX-KEYS", true),
            ("aws:SourceIp", false),
            ("aws:CurrentTime", false),
            ("s3:prefixes", false),
            ("", false),
        ];
        for (name, op) in &ops {
            assert_eq!(op.is_negated_operator(), name.contains("Not"), "{name}");
            for effect in [IAMEffect::Allow, IAMEffect::Deny] {
                for (key, list_only) in keys {
                    let want = effect == IAMEffect::Allow
                        && name.contains("Not")
                        && !name.starts_with("For")
                        && list_only;
                    assert_eq!(
                        negated_list_key_in_allow(&effect, op, key),
                        want,
                        "{effect:?} {name} {key}"
                    );
                }
            }
        }
        for key in LIST_ONLY_KEYS {
            assert!(
                PROXY_CONTEXT_KEYS.iter().any(|(k, _)| k == key),
                "{key} is not a key the proxy sets"
            );
        }
    }

    /// The iam-rs 0.15 facts option B rests on: with the key absent, a plain
    /// negated operator (`IfExists` too) is true and a set-qualified one is
    /// false (`evaluation/operator_eval.rs` `ev_*`, `set_operator_without_request_values`).
    #[test]
    fn iam_rs_reads_a_negated_operator_on_an_absent_key_as_option_b_assumes() {
        for (name, op) in every_operator() {
            if !op.is_negated_operator() {
                continue;
            }
            let value = match op.category() {
                iam_rs::OperatorType::Numeric => "5",
                iam_rs::OperatorType::Date => "2020-01-01T00:00:00Z",
                iam_rs::OperatorType::IpAddress => "10.0.0.0/8",
                _ => "x",
            };
            let stmt = IAMStatement::new(IAMEffect::Allow)
                .with_action(IAMAction::Multiple(vec!["s3:*".into()]))
                .with_resource(IAMResource::Multiple(vec!["arn:aws:s3:::b/*".into()]))
                .with_condition_struct(iam_rs::Condition::new(
                    op.clone(),
                    "s3:prefix".to_string(),
                    iam_rs::ConditionValue::String(value.into()),
                ));
            let policies = [IAMPolicy::new().add_statement(stmt)];
            assert_eq!(
                evaluate_iam(&policies, S3Action::Read, "b", "k", &Context::new()),
                !name.starts_with("For"),
                "{name}"
            );
        }
    }

    fn list_contexts(prefix: &str) -> [(S3Action, Context); 5] {
        let mut get = Context::new();
        insert_source_ip(&mut get, Some("10.1.2.3".parse().unwrap()));
        let mut list = get.clone();
        list.insert(
            "s3:prefix".to_string(),
            iam_rs::ContextValue::String(prefix.into()),
        );
        list.insert(
            "s3:delimiter".to_string(),
            iam_rs::ContextValue::String("/".into()),
        );
        list.insert(
            "s3:max-keys".to_string(),
            iam_rs::ContextValue::Number(100.0),
        );
        [
            (S3Action::Read, get.clone()),
            (S3Action::Write, get.clone()),
            (S3Action::Delete, get),
            (S3Action::List, list),
            (S3Action::Read, Context::new()),
        ]
    }

    /// Option B: an Allow with a negated condition on a LIST-only key is
    /// refused at save; a stored one grants nothing (iam-rs and compiled);
    /// the same condition in a Deny is valid.
    #[test]
    fn a_negated_list_key_condition_in_an_allow_is_refused_and_grants_nothing() {
        use crate::iam::compiled::CompiledPolicy;
        let conds = [
            serde_json::json!({"StringNotLike": {"s3:prefix": "secret/*"}}),
            serde_json::json!({"StringNotEqualsIfExists": {"s3:delimiter": "/"}}),
            serde_json::json!({"NumericNotEquals": {"s3:max-keys": "5"}}),
            serde_json::json!({"ArnNotLike": {"S3:Prefix": "secret/*"}}),
        ];
        for cond in conds {
            let verbs = ["read", "write", "delete", "list"];
            let allow = perm("Allow", &verbs, &["b/*"], Some(cond.clone()));
            let err = validate_permissions(std::slice::from_ref(&allow)).unwrap_err();
            assert!(
                err.contains("in an Allow rule")
                    && err.contains("positive condition")
                    && err.contains("Deny rule"),
                "{cond}: {err}"
            );
            let found =
                validate_permissions_with(std::slice::from_ref(&allow), ConditionPolicy::Contain)
                    .unwrap();
            assert_eq!(found.len(), 1, "{cond}: {found:?}");
            let why = contained_condition(&allow).unwrap();
            assert!(why.contains("grants nothing"), "{why}");
            let policies = vec![permission_to_iam_policy(&allow)];
            let compiled = CompiledPolicy::new(&policies);
            for (action, ctx) in list_contexts("public/") {
                assert!(
                    !evaluate_iam(&policies, action, "b", "k", &ctx),
                    "{cond} {action:?}"
                );
                assert!(
                    !evaluate_compiled(&compiled, action, "b", "k", &ctx),
                    "{cond} {action:?}"
                );
            }
            let deny = perm("Deny", &verbs, &["b/*"], Some(cond.clone()));
            assert!(
                validate_permissions(std::slice::from_ref(&deny)).is_ok(),
                "{cond}"
            );
            assert_eq!(contained_condition(&deny), None, "{cond}");
        }
        // A set-qualified negated operator is false without the key: valid,
        // and it grants only a LIST outside its pattern.
        for qualifier in ["ForAnyValue:", "ForAllValues:"] {
            let name = format!("{qualifier}StringNotLike");
            let cond = serde_json::json!({ name: {"s3:prefix": "secret/*"} });
            let allow = perm("Allow", &["read", "list"], &["b/*"], Some(cond.clone()));
            assert!(
                validate_permissions(std::slice::from_ref(&allow)).is_ok(),
                "{cond}"
            );
            let policies = vec![permission_to_iam_policy(&allow)];
            let compiled = CompiledPolicy::new(&policies);
            for (action, ctx) in list_contexts("public/") {
                let want = action == S3Action::List;
                assert_eq!(
                    evaluate_iam(&policies, action, "b", "k", &ctx),
                    want,
                    "{cond} {action:?}"
                );
                assert_eq!(
                    evaluate_compiled(&compiled, action, "b", "k", &ctx),
                    want,
                    "{cond} {action:?}"
                );
            }
        }
    }

    proptest::proptest! {
        /// Option B over random negated operators, LIST-only keys and values:
        /// the save refuses the Allow, and the stored Allow grants no request
        /// in either evaluator.
        #[test]
        fn a_stored_negated_list_key_allow_grants_nothing(
            (name, op) in proptest::sample::select(
                every_operator()
                    .into_iter()
                    .filter(|(_, op)| op.is_negated_operator() && !op.is_multivalued_operator())
                    .collect::<Vec<_>>(),
            ),
            key in proptest::sample::select(&["s3:prefix", "S3:PREFIX", "s3:delimiter", "s3:max-keys"][..]),
            value in condition_value(),
            prefix in "[a-z/]{0,6}",
            deny_too in proptest::prelude::any::<bool>(),
        ) {
            use crate::iam::compiled::CompiledPolicy;
            proptest::prop_assert!(negated_list_key_in_allow(&IAMEffect::Allow, &op, key));
            proptest::prop_assert!(!negated_list_key_in_allow(&IAMEffect::Deny, &op, key));
            let cond = serde_json::json!({ name.as_str(): { key: value } });
            let allow = perm("Allow", &["read", "write", "delete", "list"], &["b/*"], Some(cond.clone()));
            proptest::prop_assert!(validate_permissions(std::slice::from_ref(&allow)).is_err());
            let mut perms = vec![allow];
            if deny_too {
                perms.push(perm("Deny", &["list"], &["b/*"], Some(cond.clone())));
            }
            let policies: Vec<IAMPolicy> = perms.iter().map(permission_to_iam_policy).collect();
            let compiled = CompiledPolicy::new(&policies);
            for (action, ctx) in list_contexts(&prefix) {
                proptest::prop_assert!(!evaluate_iam(&policies, action, "b", "k", &ctx), "{} {:?}", cond, action);
                proptest::prop_assert!(!evaluate_compiled(&compiled, action, "b", "k", &ctx), "{} {:?}", cond, action);
            }
        }
    }
}

/// SEC F-01-R: `bucket/*` covers a bucket-level request for every action
/// but Admin (CreateBucket, DeleteBucket). Batch delete and form POST are
/// bucket-level Delete and Write requests, so they keep the retry.
#[cfg(test)]
mod bucket_glob_admin_tests {
    use super::*;
    use crate::iam::compiled::CompiledPolicy;

    fn perm(effect: &str, actions: &[&str], cond: Option<serde_json::Value>) -> Permission {
        Permission {
            id: 0,
            effect: effect.into(),
            actions: actions.iter().map(|s| s.to_string()).collect(),
            resources: vec!["releases/*".into()],
            conditions: cond,
        }
    }

    /// Every evaluator of the request path: iam-rs, compiled, legacy.
    fn allows(perms: &[Permission], action: S3Action, key: &str, ctx: &Context) -> [bool; 3] {
        let policies: Vec<IAMPolicy> = perms.iter().map(permission_to_iam_policy).collect();
        let compiled = CompiledPolicy::new(&policies);
        [
            evaluate_iam(&policies, action, "releases", key, ctx),
            evaluate_compiled(&compiled, action, "releases", key, ctx),
            evaluate(perms, action, "releases", key),
        ]
    }

    #[test]
    fn bucket_glob_gives_no_bucket_level_admin() {
        let perms = [perm("Allow", &["*"], None)];
        let ctx = Context::new();
        assert_eq!(allows(&perms, S3Action::Admin, "", &ctx), [false; 3]);
        for action in [
            S3Action::List,
            S3Action::Delete,
            S3Action::Write,
            S3Action::Read,
        ] {
            assert_eq!(allows(&perms, action, "", &ctx), [true; 3], "{action:?}");
        }
        // Object-level requests are unchanged.
        assert_eq!(allows(&perms, S3Action::Admin, "k", &ctx), [true; 3]);
    }

    /// Pins the refutation of SEC F-01: a conditioned Deny on `bucket/*`
    /// still wins on the bucket-level retry. Do not add a retry to
    /// `denied_by`: that turns object Denies into bucket-wide 403s on LIST.
    #[test]
    fn conditioned_deny_wins_on_the_bucket_level_retry() {
        let outside_office = serde_json::json!({"NotIpAddress": {"aws:SourceIp": ["10.0.0.0/8"]}});
        let mut outside = Context::new();
        insert_source_ip(&mut outside, Some("203.0.113.9".parse().unwrap()));
        let mut office = Context::new();
        insert_source_ip(&mut office, Some("10.1.2.3".parse().unwrap()));
        for (action, verb) in [(S3Action::Admin, "admin"), (S3Action::List, "list")] {
            let perms = [
                perm("Allow", &[verb], None),
                perm("Deny", &[verb], Some(outside_office.clone())),
            ];
            let policies: Vec<IAMPolicy> = perms.iter().map(permission_to_iam_policy).collect();
            let compiled = CompiledPolicy::new(&policies);
            assert!(!evaluate_compiled(
                &compiled, action, "releases", "", &outside
            ));
            assert!(!evaluate_iam(&policies, action, "releases", "", &outside));
            let expect_office = action != S3Action::Admin;
            assert_eq!(
                evaluate_compiled(&compiled, action, "releases", "", &office),
                expect_office,
                "{action:?}"
            );
        }
    }
}

#[cfg(test)]
mod condition_key_tests {
    use super::*;

    fn rule(effect: &str, cond: serde_json::Value) -> Permission {
        Permission {
            id: 0,
            effect: effect.into(),
            actions: vec!["read".into(), "list".into()],
            resources: vec!["b/*".into()],
            conditions: Some(cond),
        }
    }

    /// A condition key the proxy does not set is an unknown field: refused at
    /// save, contained when stored. A negated operator on it in an Allow was
    /// always true, and a positive one in a Deny never fired.
    #[test]
    fn a_condition_key_the_proxy_does_not_set_is_refused() {
        for (effect, cond) in [
            (
                "Allow",
                serde_json::json!({"StringNotLike": {"s3:prefx": "secret/*"}}),
            ),
            (
                "Deny",
                serde_json::json!({"StringLike": {"s3:prefx": "secret/*"}}),
            ),
            (
                "Allow",
                serde_json::json!({"StringEquals": {"aws:username": "bob"}}),
            ),
            (
                "Deny",
                serde_json::json!({"NotIpAddress": {"aws:SourceIP4": "10.0.0.0/8"}}),
            ),
            (
                "Allow",
                serde_json::json!({"DateLessThan": {"aws:CurrentTime": "2030-01-01T00:00:00Z"}}),
            ),
        ] {
            let p = rule(effect, cond.clone());
            let err = validate_permissions(std::slice::from_ref(&p))
                .expect_err(&format!("{effect} {cond} is accepted"));
            let key = cond
                .as_object()
                .unwrap()
                .values()
                .next()
                .unwrap()
                .as_object()
                .unwrap()
                .keys()
                .next()
                .unwrap()
                .clone();
            assert!(err.contains(&key), "{err}");
            assert!(
                err.contains("aws:SourceIp") && err.contains("s3:prefix"),
                "names the keys: {err}"
            );
            assert!(
                contained_condition(&p).is_some(),
                "stored {effect} {cond} is not contained"
            );
        }
        for key in ["aws:SourceIp", "AWS:SOURCEIP", "s3:prefix", "s3:delimiter"] {
            let op = if key.eq_ignore_ascii_case("aws:SourceIp") {
                "IpAddress"
            } else {
                "StringLike"
            };
            let v = if op == "IpAddress" {
                "10.0.0.0/8"
            } else {
                "a/*"
            };
            validate_permissions(&[rule("Allow", serde_json::json!({ op: { key: v } }))])
                .unwrap_or_else(|e| panic!("{key}: {e}"));
        }
        validate_permissions(&[rule(
            "Allow",
            serde_json::json!({"NumericLessThan": {"s3:max-keys": "100"}}),
        )])
        .expect("s3:max-keys");
    }
}
