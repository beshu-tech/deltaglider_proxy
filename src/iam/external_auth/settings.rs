// SPDX-License-Identifier: BUSL-1.1

//! The settings of an auth provider (`extra_config`): THE type of the field
//! on every serde shape (admin API bodies, YAML, backups, DB rows). Each key
//! has an effect; an unknown key or a wrong type is refused at parse.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// The keys of `extra_config`. A new key joins here and gets a reader below.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Known {
    /// `true`: the issuer (and the endpoints its discovery document names)
    /// may use `http://` and private addresses.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    allow_local: Option<bool>,
    /// A PEM bundle added to the trust roots, for an issuer behind a private CA.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    ca_cert_path: Option<String>,
    /// The OIDC `prompt` of the authorization request; an empty string sends none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    prompt: Option<String>,
    /// `false`: accept a sign-in whose email the provider does not mark as verified.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    require_email_verified: Option<bool>,
    /// `true`: a first sign-in that no mapping rule matches still creates a user.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    provision_unmapped: Option<bool>,
}

#[derive(Debug, Clone, PartialEq)]
enum State {
    Known(Known),
    /// A stored value that does not parse (an older release wrote it): kept
    /// as it is, and no sign-in passes through the provider.
    Refused {
        text: String,
        error: String,
    },
}

/// The settings of one provider. Only [`Deserialize`] (known keys) and
/// [`ProviderSettings::from_stored`] (a DB row) make one.
#[derive(Debug, Clone, PartialEq)]
pub struct ProviderSettings(State);

impl Default for ProviderSettings {
    fn default() -> Self {
        Self(State::Known(Known::default()))
    }
}

impl ProviderSettings {
    /// The settings of a stored row. A value that does not parse is kept as
    /// [`Self::refusal`]: the provider then refuses every sign-in (fail closed).
    pub fn from_stored(text: &str) -> Self {
        match serde_json::from_str::<serde_json::Map<String, serde_json::Value>>(text)
            .and_then(|map| serde_json::from_value::<Known>(serde_json::Value::Object(map)))
        {
            Ok(k) => Self(State::Known(k)),
            Err(e) => Self(State::Refused {
                text: text.to_string(),
                error: format!("extra_config: {e}; save the provider with valid settings"),
            }),
        }
    }

    /// Test fixture: the settings of a JSON object of known keys.
    #[cfg(test)]
    pub(crate) fn of(v: serde_json::Value) -> Self {
        serde_json::from_value(v).expect("known extra_config keys")
    }

    /// Why the stored settings are refused, if they are.
    pub fn refusal(&self) -> Option<&str> {
        match &self.0 {
            State::Known(_) => None,
            State::Refused { error, .. } => Some(error),
        }
    }

    /// No key is set (a refused value is a setting: it is kept).
    pub fn is_empty(&self) -> bool {
        matches!(&self.0, State::Known(k) if *k == Known::default())
    }

    fn known(&self) -> Option<&Known> {
        match &self.0 {
            State::Known(k) => Some(k),
            State::Refused { .. } => None,
        }
    }

    /// `allow_local`, default `false`.
    pub fn allow_local(&self) -> bool {
        self.known().and_then(|k| k.allow_local).unwrap_or(false)
    }

    /// `ca_cert_path`, trimmed; a blank path is none.
    pub fn ca_cert_path(&self) -> Option<&str> {
        self.known()
            .and_then(|k| k.ca_cert_path.as_deref())
            .map(str::trim)
            .filter(|p| !p.is_empty())
    }

    /// `prompt` as set (`Some("")` = send none), or `None` when absent.
    pub fn prompt(&self) -> Option<&str> {
        self.known().and_then(|k| k.prompt.as_deref())
    }

    /// `require_email_verified`, default `true`.
    pub fn require_email_verified(&self) -> bool {
        self.known()
            .and_then(|k| k.require_email_verified)
            .unwrap_or(true)
    }

    /// `provision_unmapped`, default `false`.
    pub fn provision_unmapped(&self) -> bool {
        self.known()
            .and_then(|k| k.provision_unmapped)
            .unwrap_or(false)
    }

    /// The stored text of these settings (a refused value as it was read).
    pub fn to_stored(&self) -> String {
        match &self.0 {
            State::Known(k) => serde_json::to_string(k).unwrap_or_default(),
            State::Refused { text, .. } => text.clone(),
        }
    }
}

impl<'de> Deserialize<'de> for ProviderSettings {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        // A map only: a derived struct also reads a sequence by position.
        struct MapOnly;
        impl<'de> serde::de::Visitor<'de> for MapOnly {
            type Value = Known;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("a map")
            }
            // The caller's map access: a refused key keeps its path.
            fn visit_map<A: serde::de::MapAccess<'de>>(self, map: A) -> Result<Known, A::Error> {
                Known::deserialize(serde::de::value::MapAccessDeserializer::new(map))
            }
        }
        d.deserialize_map(MapOnly).map(|k| Self(State::Known(k)))
    }
}

impl Serialize for ProviderSettings {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        match &self.0 {
            State::Known(k) => k.serialize(s),
            // As stored, so the key to fix shows in the API and exports.
            State::Refused { text, .. } => serde_json::from_str::<serde_json::Value>(text)
                .unwrap_or_else(|_| serde_json::Value::String(text.clone()))
                .serialize(s),
        }
    }
}

impl JsonSchema for ProviderSettings {
    fn schema_name() -> std::borrow::Cow<'static, str> {
        "ProviderSettings".into()
    }

    fn json_schema(gen: &mut schemars::SchemaGenerator) -> schemars::Schema {
        Known::json_schema(gen)
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    /// One provider document with `extra` as its `extra_config`.
    fn provider(extra: serde_json::Value) -> serde_json::Value {
        json!({
            "name": "corp", "provider_type": "oidc", "client_id": "c",
            "issuer_url": "https://id.example.com", "extra_config": extra,
        })
    }

    /// Every write path that parses a provider, as `Ok` / `Err(message)`.
    fn write_paths(extra: serde_json::Value) -> Vec<(&'static str, Result<(), String>)> {
        use crate::config_db::auth_providers::{
            CreateAuthProviderRequest, UpdateAuthProviderRequest,
        };
        let p = provider(extra.clone());
        let yaml_doc = serde_yaml::to_string(&json!({
            "access": { "iam_mode": "declarative", "auth_providers": [p.clone()] }
        }))
        .unwrap();
        let lint = {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("cfg.yaml");
            std::fs::write(&path, &yaml_doc).unwrap();
            match crate::cli::config::lint(path.to_str().unwrap()) {
                crate::cli::config::EXIT_OK => Ok(()),
                code => Err(format!("lint exit {code}")),
            }
        };
        let mut row = p.clone();
        row["id"] = json!(1);
        row["enabled"] = json!(true);
        row["priority"] = json!(0);
        row["created_at"] = json!("2026-01-01 00:00:00");
        row["updated_at"] = json!("2026-01-01 00:00:00");
        let err = |e: &dyn std::fmt::Display| e.to_string();
        vec![
            (
                "admin API create",
                serde_json::from_value::<CreateAuthProviderRequest>(p.clone())
                    .map(drop)
                    .map_err(|e| err(&e)),
            ),
            (
                "admin API update",
                serde_json::from_value::<UpdateAuthProviderRequest>(
                    json!({ "extra_config": extra }),
                )
                .map(drop)
                .map_err(|e| err(&e)),
            ),
            (
                "config file load / config apply",
                crate::config::Config::from_yaml_str(&yaml_doc)
                    .map(drop)
                    .map_err(|e| err(&e)),
            ),
            (
                "section write (access)",
                serde_json::from_value::<crate::config_sections::AccessSection>(
                    json!({ "auth_providers": [p.clone()] }),
                )
                .map(drop)
                .map_err(|e| err(&e)),
            ),
            (
                "backup restore (IAM rows)",
                serde_json::from_value::<crate::config_db::restore::IamBackup>(json!({
                    "version": 3, "users": [], "groups": [], "auth_providers": [row],
                }))
                .map(drop)
                .map_err(|e| err(&e)),
            ),
            ("config lint", lint),
        ]
    }

    /// A refused key or type names its full path, as every other admin field does.
    #[test]
    fn a_refusal_names_the_setting_inside_extra_config() {
        use crate::config_db::auth_providers::CreateAuthProviderRequest;
        let message = |extra: serde_json::Value| {
            crate::api::admin::extract::from_value::<CreateAuthProviderRequest>(provider(extra))
                .map(drop)
                .unwrap_err()
                .to_string()
        };
        assert!(
            message(json!({"allow_local": "yes"}))
                .contains(r#"The field "extra_config.allow_local" must be true or false."#),
            "{}",
            message(json!({"allow_local": "yes"}))
        );
        assert!(message(json!({"allowed_domains": []}))
            .contains(r#"The field "extra_config.allowed_domains" is not known here."#));
        assert!(message(json!([true])).contains(r#"The field "extra_config" must be an object."#));
    }

    #[test]
    fn a_stored_value_that_is_no_map_is_refused() {
        use super::ProviderSettings;
        for text in ["[true, null, null, false, true]", "\"x\"", "not json"] {
            assert!(
                ProviderSettings::from_stored(text).refusal().is_some(),
                "{text}"
            );
        }
        assert_eq!(ProviderSettings::from_stored("{}").refusal(), None);
    }

    #[test]
    fn every_write_path_refuses_an_unknown_extra_config_key() {
        for key in ["allowed_domains", "email_verified_required", "allow_locl"] {
            for (path, res) in write_paths(json!({ key: ["example.com"] })) {
                let e = res.expect_err(&format!("{path} accepted extra_config.{key}"));
                if path != "config lint" {
                    assert!(e.contains(key), "{path}: {e}");
                }
            }
        }
        // A known key of the wrong type is refused too.
        for bad in [
            json!({"prompt": 5}),
            json!({"provision_unmapped": "true"}),
            // A sequence is no map, so it is not read by position.
            json!([true, null, null, false, true]),
        ] {
            for (path, res) in write_paths(bad.clone()) {
                assert!(res.is_err(), "{path} accepted {bad}");
            }
        }
        let known = json!({
            "allow_local": true, "ca_cert_path": "/etc/ca.pem", "prompt": "login",
            "require_email_verified": false, "provision_unmapped": true,
        });
        for (path, res) in write_paths(known) {
            res.unwrap_or_else(|e| panic!("{path} refused the known keys: {e}"));
        }
    }
}
