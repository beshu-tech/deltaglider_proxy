// SPDX-License-Identifier: BUSL-1.1

//! Every IAM body refuses an unknown field: one row per body type. A field
//! the proxy does not know is never dropped (a misspelled `conditoins` stored
//! a grant with no condition, wider than its text).

use serde::de::DeserializeOwned;
use serde_json::{json, Value};

/// Parse `v` as `T`; `Err` holds the serde message.
fn parse<T: DeserializeOwned>(v: Value) -> Result<(), String> {
    serde_json::from_value::<T>(v)
        .map(|_| ())
        .map_err(|e| e.to_string())
}

type Parser = fn(Value) -> Result<(), String>;

fn perm() -> Value {
    json!({ "actions": ["read"], "resources": ["b/*"] })
}

fn provider_row() -> Value {
    json!({ "id": 1, "name": "p", "provider_type": "oidc", "enabled": true, "priority": 0,
            "scopes": "openid", "created_at": "", "updated_at": "" })
}

fn rule_row() -> Value {
    json!({ "id": 1, "provider_id": null, "priority": 0, "match_type": "email_exact",
            "match_field": "email", "match_value": "a@b.c", "group_id": 1, "created_at": "" })
}

fn identity_row() -> Value {
    json!({ "id": 1, "user_id": 1, "provider_id": 1, "external_sub": "s", "email": null,
            "display_name": null, "last_login": null, "raw_claims": null, "created_at": "" })
}

fn backup_user() -> Value {
    json!({ "id": 1, "name": "u", "access_key_id": "AK", "secret_access_key": "s",
            "enabled": true, "permissions": [perm()], "group_ids": [] })
}

fn backup_group() -> Value {
    json!({ "id": 1, "name": "g", "permissions": [perm()], "member_ids": [] })
}

fn backup(part: &str, row: Value) -> Value {
    let mut b = json!({ "version": 2, "users": [], "groups": [] });
    b[part] = json!([row]);
    b
}

/// `(name, parser, a valid body, the JSON pointer of an object in it that
/// holds a permission list or is a permission, or "" for none)`.
pub(super) fn members() -> Vec<(&'static str, Parser, Value, &'static str)> {
    use super::external_auth::{PreviewRequest, TestProviderRequest};
    use super::groups::{
        AddGroupMemberRequest, CloneGroupRequest, CreateGroupRequest, UpdateGroupRequest,
    };
    use super::row_version::{GroupDependants, ProviderDependants, UserDependants};
    use super::users::{
        CloneUserRequest, CreateUserRequest, RotateKeysRequest, SetUsersEnabledRequest,
        UpdateUserRequest,
    };
    use crate::config_db::auth_providers::{
        AuthProviderConfig, CreateAuthProviderRequest, CreateMappingRuleRequest, ExternalIdentity,
        GroupMappingRule, UpdateAuthProviderRequest, UpdateMappingRuleRequest,
    };
    use crate::config_db::restore::{BackupGroup, BackupUser, IamBackup};
    vec![
        ("Permission", parse::<crate::iam::Permission>, perm(), ""),
        (
            "CreateUserRequest",
            parse::<CreateUserRequest>,
            json!({ "name": "u", "permissions": [perm()] }),
            "/permissions/0",
        ),
        (
            "UpdateUserRequest",
            parse::<UpdateUserRequest>,
            json!({ "permissions": [perm()] }),
            "/permissions/0",
        ),
        (
            "RotateKeysRequest",
            parse::<RotateKeysRequest>,
            json!({}),
            "",
        ),
        ("CloneUserRequest", parse::<CloneUserRequest>, json!({}), ""),
        (
            "SetUsersEnabledRequest",
            parse::<SetUsersEnabledRequest>,
            json!({ "users": [{ "id": 1, "version": "0".repeat(32) }], "enabled": true }),
            "/users/0",
        ),
        (
            "CreateGroupRequest",
            parse::<CreateGroupRequest>,
            json!({ "name": "g", "permissions": [perm()] }),
            "/permissions/0",
        ),
        (
            "UpdateGroupRequest",
            parse::<UpdateGroupRequest>,
            json!({ "permissions": [perm()] }),
            "/permissions/0",
        ),
        (
            "CloneGroupRequest",
            parse::<CloneGroupRequest>,
            json!({}),
            "",
        ),
        (
            "AddGroupMemberRequest",
            parse::<AddGroupMemberRequest>,
            json!({ "user_id": 1 }),
            "",
        ),
        (
            "CreateAuthProviderRequest",
            parse::<CreateAuthProviderRequest>,
            json!({ "name": "p", "provider_type": "oidc" }),
            "",
        ),
        (
            "UpdateAuthProviderRequest",
            parse::<UpdateAuthProviderRequest>,
            json!({}),
            "",
        ),
        (
            "TestProviderRequest",
            parse::<TestProviderRequest>,
            json!({}),
            "",
        ),
        (
            "CreateMappingRuleRequest",
            parse::<CreateMappingRuleRequest>,
            json!({ "match_type": "email_exact", "match_value": "a@b.c", "group_id": 1 }),
            "",
        ),
        (
            "UpdateMappingRuleRequest",
            parse::<UpdateMappingRuleRequest>,
            json!({}),
            "",
        ),
        (
            "GroupDependants",
            parse::<GroupDependants>,
            json!({ "mapping_rules": [{ "id": 1, "version": "0".repeat(32) }] }),
            "/mapping_rules/0",
        ),
        (
            "ProviderDependants",
            parse::<ProviderDependants>,
            json!({ "mapping_rules": [], "identities": [1] }),
            "",
        ),
        (
            "UserDependants",
            parse::<UserDependants>,
            json!({ "groups": [1], "identities": [] }),
            "",
        ),
        (
            "PreviewRequest",
            parse::<PreviewRequest>,
            json!({ "email": "a@b.c" }),
            "",
        ),
        (
            "ConfigDocumentRequest",
            parse::<super::config::ConfigDocumentRequest>,
            json!({ "yaml": "" }),
            "",
        ),
        (
            "IamBackup",
            parse::<IamBackup>,
            json!({ "version": 2, "users": [backup_user()], "groups": [backup_group()] }),
            "/users/0/permissions/0",
        ),
        (
            "BackupUser",
            parse::<BackupUser>,
            backup_user(),
            "/permissions/0",
        ),
        (
            "BackupGroup",
            parse::<BackupGroup>,
            backup_group(),
            "/permissions/0",
        ),
        (
            "AuthProviderConfig",
            parse::<AuthProviderConfig>,
            provider_row(),
            "",
        ),
        (
            "GroupMappingRule",
            parse::<GroupMappingRule>,
            rule_row(),
            "",
        ),
        (
            "ExternalIdentity",
            parse::<ExternalIdentity>,
            identity_row(),
            "",
        ),
        (
            "IamBackup.auth_providers",
            parse::<IamBackup>,
            backup("auth_providers", provider_row()),
            "/auth_providers/0",
        ),
        (
            "IamBackup.mapping_rules",
            parse::<IamBackup>,
            backup("mapping_rules", rule_row()),
            "/mapping_rules/0",
        ),
        (
            "IamBackup.external_identities",
            parse::<IamBackup>,
            backup("external_identities", identity_row()),
            "/external_identities/0",
        ),
    ]
}

#[test]
fn every_iam_body_type_refuses_an_unknown_field() {
    let mut wrong = Vec::new();
    for (name, parse, valid, inner) in members() {
        if let Err(e) = parse(valid.clone()) {
            wrong.push(format!("{name}: the valid body is refused: {e}"));
            continue;
        }
        let mut top = valid.clone();
        top["zz_unknown"] = json!(1);
        match parse(top) {
            Ok(()) => wrong.push(format!("{name}: an unknown top field is dropped")),
            Err(e) if !e.contains("zz_unknown") => wrong.push(format!("{name}: {e}")),
            Err(_) => {}
        }
        if !inner.is_empty() {
            let mut nested = valid;
            nested.pointer_mut(inner).expect(inner)["conditoins"] = json!({});
            match parse(nested) {
                Ok(()) => wrong.push(format!("{name}{inner}: a misspelled field is dropped")),
                Err(e) if !e.contains("conditoins") => wrong.push(format!("{name}{inner}: {e}")),
                Err(_) => {}
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// The declarative IAM document (`declarative-iam-validate`/`-apply`,
/// `/config/apply`, the access section, the config file): a misspelled field
/// in a permission of a user or a group stops the parse.
#[test]
fn a_declarative_iam_document_refuses_a_misspelled_permission_field() {
    for (who, yaml) in [
        (
            "user",
            "access:\n  iam_users:\n    - name: y\n      access_key_id: AKIAY\n      \
             secret_access_key: s\n      permissions:\n        - actions: [read]\n          \
             resources: ['b/*']\n          conditoins: {}\n",
        ),
        (
            "group",
            "access:\n  iam_groups:\n    - name: g\n      permissions:\n        - actions: [read]\n          \
             resources: ['b/*']\n          conditoins: {}\n",
        ),
    ] {
        let err = serde_yaml::from_str::<crate::config_sections::SectionedConfig>(yaml)
            .err()
            .unwrap_or_else(|| panic!("{who}: the misspelled field is dropped"));
        assert!(err.to_string().contains("conditoins"), "{who}: {err}");
        let fixed = yaml.replace("conditoins", "conditions");
        serde_yaml::from_str::<crate::config_sections::SectionedConfig>(&fixed)
            .unwrap_or_else(|e| panic!("{who}: the valid document is refused: {e}"));
    }
}
