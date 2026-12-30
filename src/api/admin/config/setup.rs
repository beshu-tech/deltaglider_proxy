// SPDX-License-Identifier: BUSL-1.1

//! The setup wizard's write: `POST /config/setup[/validate]`.
//!
//! The body is the wizard's answers ([`SetupAnswers`]), never a document. The
//! new config is the RUNNING config with only those answers set
//! ([`SetupAnswers::apply_to`]); every other section and key, the bootstrap
//! password hash included, stays as it is. Then the shared write pipeline
//! ([`super::write`]) runs every check, the transition and the persist.

use std::path::PathBuf;
use std::sync::Arc;

use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::IntoResponse;
use axum::Json;
use serde::{Deserialize, Serialize};

use super::super::path_guard::AdminBucket;
use super::super::{AdminError, AdminState};
use super::document_level::ConfigApplyResponse;
use super::write::{
    self, Built, ConfigWrite, Mode, Outcome, Rejection, ScrubEnv, ScrubMap, Stage, Surface,
};
use crate::bucket_policy::ClientBucket;
use crate::config::{BackendConfig, Config, NamedBackendConfig};

/// The wizard's answers. It has no field for any other setting, so a setup
/// request cannot replace or clear one. An absent or empty answer keeps the
/// running value. `B` is [`AdminBucket`] on the wire and [`ClientBucket`] once admitted.
#[derive(Deserialize, Debug, Default, Clone)]
#[serde(deny_unknown_fields, bound(deserialize = "B: Deserialize<'de>"))]
pub struct SetupAnswers<B = AdminBucket> {
    #[serde(default)]
    pub access_key_id: Option<String>,
    #[serde(default)]
    pub secret_access_key: Option<String>,
    /// The connection of the default backend.
    #[serde(default)]
    pub backend: Option<SetupBackend>,
    /// A bucket that anyone may read.
    #[serde(default)]
    pub public_bucket: Option<B>,
}

/// The default backend's connection, as the wizard asks it.
#[derive(Deserialize, Debug, Clone)]
#[serde(tag = "type", rename_all = "lowercase", deny_unknown_fields)]
pub enum SetupBackend {
    Filesystem {
        path: PathBuf,
    },
    S3 {
        #[serde(default)]
        endpoint: Option<String>,
        region: String,
        force_path_style: bool,
        #[serde(default)]
        access_key_id: Option<String>,
        #[serde(default)]
        secret_access_key: Option<String>,
    },
}

fn given(v: &Option<String>) -> Option<String> {
    v.as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

impl SetupAnswers {
    /// Admit the public bucket: `403` for the coordination bucket.
    fn admit_public_bucket(
        self,
        state: &AdminState,
    ) -> Result<SetupAnswers<ClientBucket>, AdminError> {
        let public_bucket = self.public_bucket.map(|b| b.admit(state)).transpose()?;
        Ok(SetupAnswers {
            access_key_id: self.access_key_id,
            secret_access_key: self.secret_access_key,
            backend: self.backend,
            public_bucket,
        })
    }
}

impl<B: AsRef<str>> SetupAnswers<B> {
    /// THE edit of a setup write: set the answers on `cfg`, touch nothing else.
    pub(crate) fn apply_to(&self, cfg: &mut Config) -> Result<(), String> {
        let key = given(&self.access_key_id);
        let secret = self.secret_access_key.clone().filter(|s| !s.is_empty());
        if key.is_some() || secret.is_some() {
            if key.is_some() {
                cfg.access_key_id = key;
            }
            if secret.is_some() {
                cfg.secret_access_key = secret;
            }
            // Credentials end open access; a kept "none" would only be ignored with a note.
            if cfg
                .authentication
                .as_deref()
                .is_some_and(|m| m.trim().eq_ignore_ascii_case("none"))
            {
                cfg.authentication = None;
            }
        }
        if let Some(backend) = &self.backend {
            let name = cfg.default_backend_name();
            match cfg.backends.iter_mut().find(|b| b.name == name) {
                Some(entry) => set_connection(&mut entry.backend, backend),
                None => {
                    let mut fresh = BackendConfig::Filesystem {
                        path: PathBuf::new(),
                    };
                    set_connection(&mut fresh, backend);
                    cfg.add_named_backend(
                        NamedBackendConfig {
                            name: name.parse()?,
                            backend: fresh,
                            encryption: Default::default(),
                        },
                        false,
                    )?;
                }
            }
        }
        if let Some(bucket) = &self.public_bucket {
            let policy = cfg.buckets.entry(bucket.as_ref().to_string()).or_default();
            policy.public_prefixes = vec![String::new()];
            policy.public = None;
        }
        Ok(())
    }
}

/// Set the wizard's connection on a backend. The same type keeps the fields
/// the wizard does not ask (local access; the session token while the key ID stays); another type starts fresh.
fn set_connection(target: &mut BackendConfig, answer: &SetupBackend) {
    match (target, answer) {
        (BackendConfig::Filesystem { path }, SetupBackend::Filesystem { path: new }) => {
            *path = new.clone();
        }
        (
            BackendConfig::S3 {
                endpoint,
                region,
                force_path_style,
                access_key_id,
                secret_access_key,
                session_token,
                ..
            },
            SetupBackend::S3 {
                endpoint: new_endpoint,
                region: new_region,
                force_path_style: new_fps,
                access_key_id: new_key,
                secret_access_key: new_secret,
            },
        ) => {
            *endpoint = given(new_endpoint);
            *region = new_region.clone();
            *force_path_style = *new_fps;
            if let Some(k) = given(new_key) {
                // A session token belongs to the key ID it came with.
                if access_key_id.as_deref() != Some(k.as_str()) {
                    *session_token = None;
                }
                *access_key_id = Some(k);
            }
            if let Some(s) = new_secret.clone().filter(|s| !s.is_empty()) {
                *secret_access_key = Some(s);
            }
        }
        (target, SetupBackend::Filesystem { path }) => {
            *target = BackendConfig::Filesystem { path: path.clone() };
        }
        (
            target,
            SetupBackend::S3 {
                endpoint,
                region,
                force_path_style,
                access_key_id,
                secret_access_key,
            },
        ) => {
            *target = BackendConfig::S3 {
                endpoint: given(endpoint),
                region: region.clone(),
                force_path_style: *force_path_style,
                access_key_id: given(access_key_id),
                secret_access_key: secret_access_key.clone().filter(|s| !s.is_empty()),
                allow_local: false,
                session_token: None,
            };
        }
    }
}

/// One change of a setup, as the Review step names it: names only, never a value.
#[derive(Serialize, Debug, Clone, PartialEq, Eq)]
#[serde(tag = "setting", rename_all = "snake_case")]
pub enum SetupChange {
    AccessKeyId,
    SecretAccessKey,
    Authentication,
    /// The connection of one backend; `fields` are its changed keys (`path`, `endpoint`).
    Backend {
        backend: String,
        fields: Vec<String>,
    },
    /// A bucket that anyone may now read.
    PublicBucket {
        bucket: String,
    },
    /// Any other setting (a config path); a setup never makes one.
    Other {
        path: String,
    },
}

/// What differs between `old` and `new`. Each kind of change the wizard makes is
/// matched on the config fields; whatever else differs is an [`SetupChange::Other`].
pub(crate) fn setup_changes(old: &Config, new: &Config) -> Vec<SetupChange> {
    let mut out = Vec::new();
    // `rest` is `new` with each recognised change put back to `old`.
    let mut rest = new.clone();
    if old.access_key_id != new.access_key_id {
        out.push(SetupChange::AccessKeyId);
        rest.access_key_id = old.access_key_id.clone();
    }
    if old.secret_access_key != new.secret_access_key {
        out.push(SetupChange::SecretAccessKey);
        rest.secret_access_key = old.secret_access_key.clone();
    }
    if old.authentication != new.authentication {
        out.push(SetupChange::Authentication);
        rest.authentication = old.authentication.clone();
    }
    let name = new.default_backend_name();
    let entry = |c: &Config| c.backends.iter().find(|b| b.name == name).cloned();
    let (was, now) = (entry(old), entry(new));
    if was != now {
        let mut fields = Vec::new();
        let json = |e: &Option<NamedBackendConfig>| serde_json::to_value(e).unwrap_or_default();
        leaf_diff("", &json(&was), &json(&now), &mut fields);
        out.push(SetupChange::Backend {
            backend: name.clone(),
            fields,
        });
        rest.backends = rest
            .backends
            .into_iter()
            .filter_map(|b| if b.name == name { was.clone() } else { Some(b) })
            .collect();
    }
    for (bucket, policy) in &new.buckets {
        let whole_bucket_public = policy.public_prefixes == [String::new()];
        if old.buckets.get(bucket) != Some(policy) && whole_bucket_public {
            out.push(SetupChange::PublicBucket {
                bucket: bucket.clone(),
            });
            match old.buckets.get(bucket) {
                Some(p) => rest.buckets.insert(bucket.clone(), p.clone()),
                None => rest.buckets.remove(bucket),
            };
        }
    }
    out.extend(
        changed_paths(old, &rest)
            .into_iter()
            .map(|path| SetupChange::Other { path }),
    );
    out
}

/// The config paths that differ between `old` and `new` (`access.access_key_id`,
/// `storage.backends[default].path`): names only, never a value.
fn changed_paths(old: &Config, new: &Config) -> Vec<String> {
    use crate::config_sections::SectionedConfig;
    let tree = |c: &Config| serde_json::to_value(SectionedConfig::from_flat(c)).unwrap_or_default();
    let mut out = Vec::new();
    leaf_diff("", &tree(old), &tree(new), &mut out);
    out
}

fn leaf_diff(path: &str, a: &serde_json::Value, b: &serde_json::Value, out: &mut Vec<String>) {
    use serde_json::Value as V;
    if a == b {
        return;
    }
    let join = |k: &str| {
        if path.is_empty() {
            k.to_string()
        } else {
            format!("{path}.{k}")
        }
    };
    let named = |v: &V| -> Option<Vec<(String, V)>> {
        v.as_array()?
            .iter()
            .map(|e| Some((e.get("name")?.as_str()?.to_string(), e.clone())))
            .collect()
    };
    match (a, b) {
        (V::Object(x), V::Object(y)) => {
            let mut keys: Vec<&String> = x.keys().chain(y.keys()).collect();
            keys.sort();
            keys.dedup();
            for k in keys {
                leaf_diff(
                    &join(k),
                    x.get(k).unwrap_or(&V::Null),
                    y.get(k).unwrap_or(&V::Null),
                    out,
                );
            }
        }
        (V::Null, V::Object(_)) | (V::Object(_), V::Null) => {
            let empty = V::Object(Default::default());
            let (x, y) = if a.is_null() {
                (&empty, b)
            } else {
                (a, &empty)
            };
            leaf_diff(path, x, y, out);
        }
        _ => match (named(a), named(b)) {
            (Some(x), Some(y)) => {
                let mut names: Vec<&String> = x.iter().chain(y.iter()).map(|(n, _)| n).collect();
                names.sort();
                names.dedup();
                let find = |list: &[(String, V)], n: &str| {
                    list.iter()
                        .find(|(m, _)| m == n)
                        .map(|(_, v)| v.clone())
                        .unwrap_or(V::Null)
                };
                for n in names {
                    leaf_diff(&format!("{path}[{n}]"), &find(&x, n), &find(&y, n), out);
                }
            }
            _ => out.push(path.to_string()),
        },
    }
}

/// Body of `POST /config/setup` and `/config/setup/validate`.
#[derive(Serialize)]
pub struct SetupResponse {
    #[serde(flatten)]
    pub result: ConfigApplyResponse,
    /// What this setup changes (validate) or changed (apply).
    pub changes: Vec<SetupChange>,
    /// False while IAM users exist: then S3 clients sign with IAM keys, not the bootstrap pair.
    pub bootstrap_keys_sign: bool,
}

async fn run_setup(
    state: &Arc<AdminState>,
    headers: &HeaderMap,
    answers: SetupAnswers<ClientBucket>,
    mode: Mode,
) -> (StatusCode, SetupResponse) {
    let no_env = ScrubMap::new();
    let write = ConfigWrite::new(
        Surface::Setup,
        mode,
        Some(headers),
        &no_env,
        super::StorageJudge::judged(),
    );
    let bootstrap_keys_sign = !matches!(
        &**state.iam_state.load(),
        crate::iam::IamState::Iam(index) if !index.is_empty()
    );
    let mut changes = Vec::new();
    let result = write::run(state, write, |running| {
        let mut incoming = running.clone();
        answers
            .apply_to(&mut incoming)
            .map_err(|e| Rejection::new(Stage::Build, StatusCode::BAD_REQUEST, e))?;
        changes = setup_changes(running, &incoming);
        Ok(Built {
            incoming,
            warnings: Vec::new(),
        })
    })
    .await;
    let (status, mut resp) = match result.outcome {
        // A dry run that passed: nothing applied, nothing refused.
        Outcome::Validated {
            warnings, restart, ..
        } => (
            StatusCode::OK,
            ConfigApplyResponse {
                applied: false,
                persisted: false,
                requires_restart: !restart.is_empty(),
                warnings: [warnings.check_new, warnings.env].concat(),
                existing_warnings: warnings.existing,
                error: None,
                current_version: None,
                persist_error: None,
                conversions: Default::default(),
                atomic_writes: None,
                encryption_downgrades: Vec::new(),
                open_access: None,
                storage: None,
            },
        ),
        outcome => super::document_level::shape_apply(outcome),
    };
    let status = dry_run_status(mode, status, &resp);
    resp.scrub_env(&result.refs);
    (
        status,
        SetupResponse {
            result: resp,
            changes,
            bootstrap_keys_sign,
        },
    )
}

/// A dry run whose every refusal is a tick (open access, downgrades, storage rows) answers 200:
/// the tick lists ride only when every fatal error is one of their rows. The apply keeps 422.
fn dry_run_status(mode: Mode, status: StatusCode, resp: &ConfigApplyResponse) -> StatusCode {
    let tick_only = resp.open_access.is_some()
        || !resp.encryption_downgrades.is_empty()
        || resp
            .storage
            .as_ref()
            .is_some_and(|s| !s.storage_confirm_all.is_empty());
    if mode == Mode::DryRun && status == StatusCode::UNPROCESSABLE_ENTITY && tick_only {
        StatusCode::OK
    } else {
        status
    }
}

/// `POST /api/admin/config/setup`: apply the wizard's answers over the running config.
pub async fn apply_setup(
    State(state): State<Arc<AdminState>>,
    headers: HeaderMap,
    super::super::extract::AdminJson(answers): super::super::extract::AdminJson<SetupAnswers>,
) -> impl IntoResponse {
    let answers = match answers.admit_public_bucket(&state) {
        Ok(a) => a,
        Err(e) => return e.into_response(),
    };
    let (status, body) = run_setup(&state, &headers, answers, Mode::Apply).await;
    (status, Json(body)).into_response()
}

/// `POST /api/admin/config/setup/validate`: what the apply would change, with no change.
pub async fn validate_setup(
    State(state): State<Arc<AdminState>>,
    headers: HeaderMap,
    super::super::extract::AdminJson(answers): super::super::extract::AdminJson<SetupAnswers>,
) -> impl IntoResponse {
    let answers = match answers.admit_public_bucket(&state) {
        Ok(a) => a,
        Err(e) => return e.into_response(),
    };
    let (status, body) = run_setup(&state, &headers, answers, Mode::DryRun).await;
    (status, Json(body)).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn configured() -> Config {
        let yaml = "access:\n  access_key_id: OLDKEY0001\n  secret_access_key: old-secret-0001\n  authentication: none\nstorage:\n  backends:\n  - name: main\n    type: s3\n    endpoint: http://127.0.0.1:9000\n    region: eu-1\n    access_key_id: S3KEY\n    secret_access_key: s3-secret\n    allow_local: true\n  - name: other\n    type: filesystem\n    path: /srv/other\n  default_backend: main\n  buckets:\n    keep:\n      compression: false\nadvanced:\n  listen_addr: 127.0.0.1:7777\n  cache_size_mb: 300\n  bootstrap_password_hash: \"$2b$12$running\"\n";
        let (cfg, _) = Config::validate_document(yaml).expect("valid test config");
        cfg
    }

    fn s3(endpoint: &str, key: &str, secret: &str) -> SetupBackend {
        SetupBackend::S3 {
            endpoint: Some(endpoint.into()),
            region: "eu-1".into(),
            force_path_style: true,
            access_key_id: Some(key.into()),
            secret_access_key: Some(secret.into()),
        }
    }

    /// A dry run that waits only for a tick answers 200; the apply and every other refusal keep their status.
    #[test]
    fn only_a_dry_run_that_waits_for_a_tick_answers_200() {
        let refusal = |edit: &dyn Fn(&mut ConfigApplyResponse)| {
            let (_, mut resp) = super::super::document_level::shape_apply(Outcome::Rejected(
                Rejection::new(Stage::Transition, StatusCode::UNPROCESSABLE_ENTITY, "tick"),
            ));
            edit(&mut resp);
            resp
        };
        let rows = |all: &str| {
            Some(crate::config::StorageRefusal {
                storage_changes: Vec::new(),
                storage_confirm_all: all.into(),
            })
        };
        let tick =
            refusal(&|r| r.open_access = Some(crate::config::OpenAccessChange::users_removed()));
        let tickable = refusal(&|r| r.storage = rows("all@d"));
        let untickable = refusal(&|r| r.storage = rows(""));
        let downgrades = refusal(&|r| {
            r.encryption_downgrades = vec![crate::config::EncryptionDowngrade {
                subject: "releases".into(),
                token: "releases".into(),
                served_elsewhere: false,
                kind: crate::config::DowngradeKind::Bucket,
                name: Some("releases".into()),
                before: "aes256-gcm-proxy".into(),
            }]
        });
        let plain = refusal(&|_| {});
        let s422 = StatusCode::UNPROCESSABLE_ENTITY;
        assert_eq!(dry_run_status(Mode::DryRun, s422, &tick), StatusCode::OK);
        assert_eq!(
            dry_run_status(Mode::DryRun, s422, &tickable),
            StatusCode::OK
        );
        assert_eq!(
            dry_run_status(Mode::DryRun, s422, &downgrades),
            StatusCode::OK
        );
        assert_eq!(dry_run_status(Mode::Apply, s422, &tick), s422);
        assert_eq!(dry_run_status(Mode::DryRun, s422, &plain), s422);
        assert_eq!(dry_run_status(Mode::DryRun, s422, &untickable), s422);
        assert_eq!(
            dry_run_status(Mode::DryRun, StatusCode::CONFLICT, &tick),
            StatusCode::CONFLICT
        );
    }

    /// Each answer set changes exactly its own paths, and nothing else.
    #[test]
    fn a_setup_changes_only_the_answers_it_holds() {
        use SetupChange as C;
        let backend = |fields: &[&str]| C::Backend {
            backend: "main".into(),
            fields: fields.iter().map(|f| f.to_string()).collect(),
        };
        let cases: Vec<(SetupAnswers<String>, Vec<SetupChange>)> = vec![
            (SetupAnswers::default(), vec![]),
            (
                SetupAnswers {
                    access_key_id: Some("NEWKEY0002".into()),
                    ..Default::default()
                },
                vec![C::AccessKeyId, C::Authentication],
            ),
            (
                SetupAnswers {
                    secret_access_key: Some("new-secret-0002".into()),
                    ..Default::default()
                },
                vec![C::SecretAccessKey, C::Authentication],
            ),
            (
                SetupAnswers {
                    backend: Some(s3("https://s3.example.com", "", "")),
                    ..Default::default()
                },
                vec![backend(&["endpoint"])],
            ),
            (
                SetupAnswers {
                    backend: Some(SetupBackend::Filesystem {
                        path: "/srv/data".into(),
                    }),
                    ..Default::default()
                },
                vec![backend(&[
                    "access_key_id",
                    "allow_local",
                    "endpoint",
                    "force_path_style",
                    "path",
                    "region",
                    "secret_access_key",
                    "type",
                ])],
            ),
            (
                SetupAnswers {
                    public_bucket: Some("pub".into()),
                    ..Default::default()
                },
                vec![C::PublicBucket {
                    bucket: "pub".into(),
                }],
            ),
            (
                SetupAnswers {
                    public_bucket: Some("my.site.example".into()),
                    ..Default::default()
                },
                vec![C::PublicBucket {
                    bucket: "my.site.example".into(),
                }],
            ),
        ];
        for (answers, want) in cases {
            let old = configured();
            let mut new = old.clone();
            answers.apply_to(&mut new).unwrap();
            assert_eq!(setup_changes(&old, &new), want, "{answers:?}");
            assert_eq!(new.bootstrap_password_hash, old.bootstrap_password_hash);
            assert_eq!(new.listen_addr, old.listen_addr);
            assert_eq!(new.cache_size_mb, old.cache_size_mb);
            assert_eq!(new.buckets.get("keep"), old.buckets.get("keep"));
            assert_eq!(
                new.backends.iter().find(|b| b.name == "other"),
                old.backends.iter().find(|b| b.name == "other")
            );
        }
    }

    /// The same backend type keeps local access and blank keys keep the saved ones.
    #[test]
    fn a_setup_on_the_same_backend_type_keeps_what_it_does_not_ask() {
        let old = configured();
        let mut new = old.clone();
        SetupAnswers::<String> {
            backend: Some(s3("http://127.0.0.1:9000", "", "")),
            ..Default::default()
        }
        .apply_to(&mut new)
        .unwrap();
        assert_eq!(new, old);
    }

    /// Any change the wizard does not make is named as another setting, by its path.
    #[test]
    fn a_change_outside_the_answers_is_another_setting() {
        let old = configured();
        let mut new = old.clone();
        new.cache_size_mb += 1;
        new.buckets.get_mut("keep").unwrap().public_prefixes = vec!["docs/".into()];
        assert_eq!(
            setup_changes(&old, &new),
            vec![
                SetupChange::Other {
                    path: "advanced.cache_size_mb".into()
                },
                SetupChange::Other {
                    path: "storage.buckets.keep.public_prefixes".into()
                },
            ]
        );
    }

    /// A new key ID ends the session token of the old one; the same key ID keeps it.
    #[test]
    fn a_new_s3_key_id_drops_the_old_session_token() {
        let mut old = configured();
        if let BackendConfig::S3 { session_token, .. } = &mut old.backends[0].backend {
            *session_token = Some("tok".into());
        }
        let token = |c: &Config| match &c.backends[0].backend {
            BackendConfig::S3 { session_token, .. } => session_token.clone(),
            _ => unreachable!(),
        };
        for (key, kept) in [("S3KEY", true), ("NEWS3KEY", false), ("", true)] {
            let mut new = old.clone();
            SetupAnswers::<String> {
                backend: Some(s3("http://127.0.0.1:9000", key, "")),
                ..Default::default()
            }
            .apply_to(&mut new)
            .unwrap();
            assert_eq!(token(&new).is_some(), kept, "{key}");
        }
    }

    /// The body names the wizard's answers only: any other key, or a bad bucket name, is refused.
    #[test]
    fn a_setup_body_with_another_setting_is_refused() {
        for body in [
            r#"{"bootstrap_password_hash":"$2b$12$x"}"#,
            r#"{"advanced":{"listen_addr":"0.0.0.0:1"}}"#,
            r#"{"backend":{"type":"s3","region":"r","force_path_style":true,"allow_local":true}}"#,
            r#"{"public_bucket":"../etc"}"#,
        ] {
            assert!(
                serde_json::from_str::<SetupAnswers>(body).is_err(),
                "{body}"
            );
        }
    }
}
