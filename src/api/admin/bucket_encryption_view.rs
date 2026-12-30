// SPDX-License-Identifier: BUSL-1.1

//! The `effective_encryption` of one bucket, as the admin bucket list
//! (`GET /_/api/admin/buckets`) reports it (issue #116, P2).
//!
//! The admin UI never decides a bucket's encryption itself: it shows this
//! answer. The answer comes from [`Config::encryption_of`],
//! the same resolver that the re-encrypt job, the legacy-key scan and the
//! apply notes use, so the bucket card cannot disagree with the engine.

use crate::config::{resolve_site_keys, BackendEncryptionConfig, Config, EncryptionSite, KeyScope};
use serde::Serialize;

/// How one bucket's new writes are encrypted, and where that comes from.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct EffectiveEncryption {
    /// `none`, `aes256-gcm-proxy`, `sse-kms` or `sse-s3`.
    pub mode: String,
    /// `bucket`: the bucket's own `encryption` block. `backend`: the
    /// bucket inherits the encryption of `backend`.
    pub source: &'static str,
    /// The raw backend that stores the bucket.
    pub backend: String,
    /// Proxy mode: a key is configured. Native modes: always true.
    pub has_key: bool,
    /// The key id that new writes carry (proxy mode).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub key_id: Option<String>,
    /// The decrypt-only legacy key id of the site (bucket or backend).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub legacy_key_id: Option<String>,
    /// The real buckets whose sealed objects the bucket also opens
    /// (`previous_locations` of its own block).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub previous_locations: Vec<String>,
    /// Objects show the backend's stored ETag, not the MD5 (proxy mode).
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub opaque_etag: bool,
    /// SSE-KMS: the KMS key (an identifier, not a secret).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kms_key_id: Option<String>,
    /// The bucket's own key comes from this environment variable
    /// (`key: ${env:NAME}` in the file): the UI shows it read-only.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub key_env: Option<String>,
    /// New writes are stored encrypted. Proxy mode without a key is
    /// false: the proxy refuses those writes.
    pub encrypts: bool,
    /// The bucket's conversion to encryption (a marker in the bucket);
    /// `None` without one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub conversion: Option<ConversionView>,
    /// A re-encrypt job can change objects of this bucket: it encrypts
    /// with a proxy key, or it is plaintext and can still read an older key.
    pub reencrypt: bool,
    /// The config fixes the bucket's backend (`backend:`, or a single
    /// backend). A bucket's own `encryption` block needs that, so an edit
    /// that adds one also sets `backend:` when this is false.
    pub pinned: bool,
    /// The pin of an unpinned bucket keeps it where it is (no alias becomes
    /// active), so the edit may confirm its own `bucket:<name>` row.
    pub pin_confirms_itself: bool,
    /// The modes that the bucket's own block accepts. Without proven
    /// atomic writes on the backend, `aes256-gcm-proxy` is not among them
    /// (see [`apply_capability`]).
    pub bucket_modes: Vec<&'static str>,
    /// The atomic-writes verdict of the bucket's backend (`None`: not
    /// checked yet). Encryption with a proxy key needs atomic writes.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub capability: Option<crate::coordination::CapabilityVerdict>,
    /// Why `aes256-gcm-proxy` is not offered (the backend has no proven
    /// atomic writes), with the doc link; `None` when it is offered.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub proxy_unavailable: Option<String>,
    /// The atomic-writes verdict of the backend in plain words (the
    /// server's wording), or `None` without a verdict.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub capability_words: Option<String>,
    /// What the bucket's backend does on its own: the encryption that
    /// "Inherit" gives the bucket (equal to the top-level fields when
    /// `source` is `backend`).
    pub inherited: InheritedEncryption,
}

/// The conversion state of a bucket, as the bucket card shows it
/// (`docs/plan/encryption-conversion-marker.md` section 6).
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct ConversionView {
    /// A marker of this bucket whose deadline is ahead: clients read the
    /// plaintext history.
    pub open: bool,
    /// The marker's times (unix seconds, backend clock) and run id; `None`
    /// without a marker. A marker with `open: false` passed its deadline:
    /// the conversion stopped before it finished.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cutoff: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub deadline: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub run: Option<String>,
    /// Objects that the latest re-encrypt job on this node converted
    /// although clients could not read them (stored after the cutoff).
    pub adopted_after_cutoff: i64,
    /// The latest re-encrypt job of the bucket on this node (job ids are
    /// node-local).
    pub job_on_this_node: Option<ConversionJob>,
    /// The backend keeps old versions of the bucket's objects, so a Resume
    /// can also ask to purge the old unencrypted versions. Read only for a
    /// bucket with a marker.
    pub versioned: bool,
    /// The versioning read failed: `versioned` is then unknown (shown as
    /// `false`), and Resume asks the purge question anyway. The job reads
    /// the versioning again before it purges. The same shape as
    /// `ConversionPreview::versioning_error`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub versioning_error: Option<String>,
}

/// Pure: `versioned` and `versioning_error` of a view from the versioning
/// read (`None`: not read).
fn versioning_fields(read: Option<&Result<bool, String>>) -> (bool, Option<String>) {
    match read {
        Some(Ok(v)) => (*v, None),
        Some(Err(e)) => (false, Some(e.clone())),
        None => (false, None),
    }
}

/// A re-encrypt job, as the conversion row shows it.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ConversionJob {
    pub id: i64,
    pub status: String,
    pub percent: Option<u8>,
    /// Objects the job failed: a `completed` job with failures did not end clean.
    pub failed: i64,
}

/// The backend's own encryption, as a bucket without its own block gets it.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct InheritedEncryption {
    pub mode: String,
    pub encrypts: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub key_id: Option<String>,
}

/// The encryption of `backend` itself, through the site visitor.
fn backend_own(cfg: &Config, backend: &str) -> Option<InheritedEncryption> {
    let enc = cfg.encryption_at(&EncryptionSite::Backend(backend.to_string()))?;
    let keys = resolve_site_keys(KeyScope::Backend(backend), enc);
    let encrypts = match enc {
        BackendEncryptionConfig::None { .. } => false,
        BackendEncryptionConfig::Aes256GcmProxy { .. } => matches!(keys.primary, Some(Ok(_))),
        BackendEncryptionConfig::SseKms { .. } | BackendEncryptionConfig::SseS3 { .. } => true,
    };
    Some(InheritedEncryption {
        mode: enc.mode_tag().to_string(),
        encrypts,
        key_id: keys.primary_id().map(str::to_string),
    })
}

/// Pure: the effective encryption of the bucket at `place`. `None` when
/// the bucket routes to an undefined backend.
pub fn effective_encryption(
    cfg: &Config,
    place: &crate::config::BucketPlace,
) -> Option<EffectiveEncryption> {
    let e = cfg.encryption_of(place)?;
    let name = place.bucket().to_string();
    // The mode and key id as the engine writes them (WriteEncryption: the
    // proxy key id, or the KMS key of SSE-KMS).
    let write = e.write_encryption();
    let keys = e.site_keys();
    let primary_ok = matches!(keys.primary, Some(Ok(_)));
    let (has_key, encrypts) = match e.config {
        BackendEncryptionConfig::None { .. } => (false, false),
        BackendEncryptionConfig::Aes256GcmProxy { key, .. } => (key.is_some(), primary_ok),
        BackendEncryptionConfig::SseKms { .. } | BackendEncryptionConfig::SseS3 { .. } => {
            (true, true)
        }
    };
    let is_kms = matches!(e.config, BackendEncryptionConfig::SseKms { .. });
    let kms_key_id = write.key_id.clone().filter(|_| is_kms);
    // The proxy key id of the writes. With no key, an explicit id still
    // shows (what the writes would carry once a key is set).
    let key_id = match e.config {
        BackendEncryptionConfig::Aes256GcmProxy { key_id, .. } => {
            write.key_id.clone().or_else(|| key_id.clone())
        }
        _ => None,
    };
    let legacy_key_id = keys
        .legacy_id()
        .map(str::to_string)
        .or_else(|| e.config.legacy_key_id().map(str::to_string));
    let key_env = if e.from_bucket {
        e.config.primary_key().and_then(|k| {
            cfg.env_refs
                .iter()
                .find(|(_, v)| v.as_str() == k)
                .map(|(n, _)| n.clone())
        })
    } else {
        None
    };
    let reencrypt = match e.config {
        BackendEncryptionConfig::Aes256GcmProxy { .. } => primary_ok,
        BackendEncryptionConfig::None { .. } => {
            legacy_key_id.is_some() || !cfg.key_ids_readable_on(&name, Some(&e.backend)).is_empty()
        }
        // The job cannot verify an AWS-side mode (maintenance::resolve_desired).
        BackendEncryptionConfig::SseKms { .. } | BackendEncryptionConfig::SseS3 { .. } => false,
    };
    let inherited = backend_own(cfg, &e.backend)?;
    let pinned = cfg.bucket_storage(&name).is_some();
    Some(EffectiveEncryption {
        inherited,
        mode: write.mode.clone(),
        source: if e.from_bucket { "bucket" } else { "backend" },
        backend: e.backend.clone(),
        has_key,
        key_id,
        legacy_key_id,
        previous_locations: e.config.previous_locations().to_vec(),
        opaque_etag: e.config.opaque_etag(),
        kms_key_id,
        key_env,
        encrypts,
        conversion: None,
        reencrypt,
        pinned,
        pin_confirms_itself: !pinned && cfg.pin_confirms_itself(&name, &e.backend),
        bucket_modes: cfg.bucket_encryption_modes(&e.backend),
        capability: None,
        proxy_unavailable: None,
        capability_words: None,
    })
}

/// Pure: the atomic-writes verdict of the bucket's backend into the view
/// (N2). A verdict that does not prove atomic writes (non-CAS, unknown)
/// takes `aes256-gcm-proxy` out of `bucket_modes` and says why in
/// `proxy_unavailable`. No verdict yet offers it (the apply probes).
pub fn apply_capability(
    e: &mut EffectiveEncryption,
    verdict: Option<crate::coordination::CapabilityVerdict>,
) {
    if let Some(reason) = verdict
        .as_ref()
        .and_then(|v| crate::coordination::atomicity::proxy_unavailable_reason(&e.backend, v))
    {
        e.bucket_modes.retain(|m| *m != "aes256-gcm-proxy");
        e.proxy_unavailable = Some(reason);
    }
    e.capability_words = verdict
        .as_ref()
        .map(crate::coordination::atomicity::verdict_words);
    e.capability = verdict;
}

/// Fill in the conversion state of each bucket in `rows` that encrypts
/// with a proxy key: its marker from the encrypting wrapper's window
/// cache (one marker read per bucket per minute, 8 at once; this node's
/// apply, job and Resume write through it, so their result shows at
/// once) and its latest re-encrypt job on this node.
pub async fn attach_conversions(
    engine: &crate::deltaglider::DynEngine,
    jobs_db: Option<&std::sync::Arc<tokio::sync::Mutex<crate::config_db::JobsDb>>>,
    rows: &mut [(&str, &mut Option<EffectiveEncryption>)],
) {
    let wanted: Vec<String> = rows
        .iter()
        .filter(|(_, e)| {
            e.as_ref()
                .is_some_and(|e| e.mode == "aes256-gcm-proxy" && e.encrypts)
        })
        .map(|(b, _)| b.to_ascii_lowercase())
        .collect();
    let states =
        super::config::conversion_start::in_parallel(&wanted, |b| marker_state(engine, b)).await;
    let markers: std::collections::HashMap<String, _> =
        wanted.iter().cloned().zip(states).collect();
    let with_marker: Vec<String> = markers
        .iter()
        .filter(|(_, m)| m.is_some())
        .map(|(b, _)| b.clone())
        .collect();
    let versioning = super::config::conversion_start::in_parallel(&with_marker, |b| async move {
        use crate::storage::StorageBackend;
        engine
            .storage()
            .bucket_versioning(b)
            .await
            .map_err(|e| e.to_string())
    })
    .await;
    let versioned: std::collections::HashMap<String, Result<bool, String>> =
        with_marker.into_iter().zip(versioning).collect();
    let db = match jobs_db {
        Some(db) if !markers.is_empty() => Some(db.lock().await),
        _ => None,
    };
    for (bucket, eff) in rows.iter_mut() {
        let Some(eff) = eff.as_mut() else { continue };
        let key = bucket.to_ascii_lowercase();
        let Some(Some((fields, server_now))) = markers.get(&key) else {
            continue;
        };
        let job = db.as_ref().and_then(|db| {
            db.jobs()
                .oneoff_latest_for_bucket(&key, "reencrypt")
                .unwrap_or_else(|e| {
                    tracing::warn!(
                        "conversion view of {key}: reading its re-encrypt job failed: {e}"
                    );
                    None
                })
        });
        let adopted = job.as_ref().map_or(0, |j| j.counters.adopted);
        let view = eff.conversion.get_or_insert_with(Default::default);
        view.open = *server_now < fields.deadline;
        view.cutoff = Some(fields.cutoff);
        view.deadline = Some(fields.deadline);
        view.run = Some(crate::storage::encrypting::conversion::run_label(
            &fields.run,
        ));
        view.adopted_after_cutoff = adopted;
        (view.versioned, view.versioning_error) = versioning_fields(versioned.get(&key));
        view.job_on_this_node = job.map(|j| ConversionJob {
            percent: crate::maintenance::display_percent(&j),
            id: j.id,
            status: j.status.to_string(),
            failed: j.counters.failed,
        });
    }
}

/// The marker of `bucket` with the backend's time, when it is this
/// bucket's (a foreign or unreadable marker shows nothing here).
async fn marker_state(
    engine: &crate::deltaglider::DynEngine,
    bucket: &str,
) -> Option<(crate::storage::encrypting::conversion::Fields, i64)> {
    use crate::storage::encrypting::conversion::{ConversionOp, ConversionReply, MarkerState};
    use crate::storage::StorageBackend;
    match engine
        .storage()
        .conversion(bucket, ConversionOp::CachedStatus)
        .await
    {
        Ok(ConversionReply::Status(MarkerState::Ours { fields, server_now })) => {
            Some((fields, server_now))
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The place of `bucket`: fixed by `c`, else held by `held`.
    fn eff(c: &Config, bucket: &str, held: Option<&str>) -> Option<EffectiveEncryption> {
        let place = crate::config::BucketPlace::fixed(c, bucket)
            .or_else(|| crate::config::BucketPlace::recorded(c, bucket, held?))?;
        effective_encryption(c, &place)
    }

    /// ARCH F-03: a failed versioning read is not "not versioned".
    #[test]
    fn a_failed_versioning_read_is_reported() {
        let failed = Err("SlowDown".to_string());
        assert_eq!(
            versioning_fields(Some(&failed)),
            (false, Some("SlowDown".into()))
        );
        assert_eq!(versioning_fields(Some(&Ok(true))), (true, None));
        assert_eq!(versioning_fields(Some(&Ok(false))), (false, None));
        assert_eq!(versioning_fields(None), (false, None));
        let view = ConversionView {
            versioning_error: Some("SlowDown".into()),
            ..Default::default()
        };
        let json = serde_json::to_value(&view).unwrap();
        assert_eq!(json["versioning_error"], "SlowDown");
        let json = serde_json::to_value(ConversionView::default()).unwrap();
        assert!(json.get("versioning_error").is_none());
    }

    const KA: &str = "1111111111111111111111111111111111111111111111111111111111111111";
    const KB: &str = "2222222222222222222222222222222222222222222222222222222222222222";

    /// hetzner-fsn1 (plaintext, default) and local-disk (proxy AES).
    /// db-archive has its own key on hetzner-fsn1; downloads inherits.
    fn cfg(db_archive: &str) -> Config {
        Config::from_yaml_str(&format!(
            r#"
storage:
  backends:
    - name: hetzner-fsn1
      type: filesystem
      path: /tmp/dgp-eff-enc-a
    - name: local-disk
      type: filesystem
      path: /tmp/dgp-eff-enc-b
      encryption:
        mode: aes256-gcm-proxy
        key: "{KA}"
        key_id: local-2026
  buckets:
    downloads: {{ backend: hetzner-fsn1 }}
    db-archive: {db_archive}
"#
        ))
        .unwrap()
    }

    #[test]
    fn a_bucket_key_is_reported_with_its_source() {
        let c = cfg(&format!(
            "{{ backend: hetzner-fsn1, encryption: {{ mode: aes256-gcm-proxy, key: \"{KB}\", key_id: db-archive-2026-10 }} }}"
        ));
        let e = eff(&c, "db-archive", Some("hetzner-fsn1")).unwrap();
        assert_eq!(e.mode, "aes256-gcm-proxy");
        assert_eq!(e.source, "bucket");
        assert_eq!(e.backend, "hetzner-fsn1");
        assert_eq!(e.key_id.as_deref(), Some("db-archive-2026-10"));
        assert!(e.has_key && e.encrypts && e.reencrypt && e.pinned);
        assert_eq!(e.legacy_key_id, None);
        assert_eq!(e.bucket_modes, vec!["none", "aes256-gcm-proxy"]);
        // Without atomic writes on the backend, proxy AES is not offered,
        // and the view says why (N2 review).
        let mut no_cas = e.clone();
        apply_capability(
            &mut no_cas,
            Some(crate::coordination::CapabilityVerdict::NonCas),
        );
        assert_eq!(no_cas.bucket_modes, vec!["none"]);
        assert!(no_cas
            .proxy_unavailable
            .as_deref()
            .is_some_and(|r| r.contains("atomic writes") && r.contains("hetzner-fsn1")));
        let mut cas = e.clone();
        apply_capability(
            &mut cas,
            Some(crate::coordination::CapabilityVerdict::CasVerified {
                via: crate::coordination::VerifiedVia::Probe,
                if_match: Default::default(),
            }),
        );
        assert_eq!(cas.bucket_modes, vec!["none", "aes256-gcm-proxy"]);
        assert_eq!(cas.proxy_unavailable, None);
        // The neighbour on the same backend stays plaintext.
        // Inherit would give the backend's plaintext.
        assert_eq!(e.inherited.mode, "none");
        assert!(!e.inherited.encrypts);
        let d = eff(&c, "downloads", Some("hetzner-fsn1")).unwrap();
        assert_eq!((d.mode.as_str(), d.source), ("none", "backend"));
        assert!(!d.encrypts && !d.reencrypt);
    }

    #[test]
    fn an_inherited_mode_names_the_backend_that_holds_the_bucket() {
        let c = cfg("{ backend: hetzner-fsn1 }");
        // `stray` has no route; the listing found it on local-disk.
        let e = eff(&c, "stray", Some("local-disk")).unwrap();
        assert_eq!((e.source, e.backend.as_str()), ("backend", "local-disk"));
        assert_eq!(e.key_id.as_deref(), Some("local-2026"));
        assert!(e.encrypts && !e.pinned && e.pin_confirms_itself);
        assert_eq!(e.inherited.key_id.as_deref(), Some("local-2026"));
    }

    #[test]
    fn an_alias_only_bucket_does_not_confirm_its_own_pin() {
        let c = cfg("{ alias: logs }");
        let e = eff(&c, "db-archive", Some("local-disk")).unwrap();
        assert!(!e.pinned && !e.pin_confirms_itself);
    }

    #[test]
    fn off_for_this_bucket_keeps_the_legacy_key_and_can_be_reencrypted() {
        let c = cfg(&format!(
            "{{ backend: hetzner-fsn1, encryption: {{ mode: none, legacy_key: \"{KB}\", legacy_key_id: db-archive-2026-10 }} }}"
        ));
        let e = eff(&c, "db-archive", None).unwrap();
        assert_eq!((e.mode.as_str(), e.source), ("none", "bucket"));
        assert_eq!(e.legacy_key_id.as_deref(), Some("db-archive-2026-10"));
        assert!(!e.encrypts && !e.has_key && e.reencrypt);
    }

    #[test]
    fn a_key_from_an_env_reference_names_its_variable() {
        let mut c = cfg(&format!(
            "{{ backend: hetzner-fsn1, encryption: {{ mode: aes256-gcm-proxy, key: \"{KB}\", key_id: db-archive-2026-10 }} }}"
        ));
        c.env_refs.insert("DB_ARCHIVE_KEY".into(), KB.into());
        let e = eff(&c, "db-archive", None).unwrap();
        assert_eq!(e.key_env.as_deref(), Some("DB_ARCHIVE_KEY"));
        // The JSON never carries a key.
        let json = serde_json::to_string(&e).unwrap();
        assert!(!json.contains(KB), "{json}");
    }

    /// Native SSE on a bucket of an S3 backend (P3): the KMS key is the
    /// key id of the write, and the bucket offers every mode.
    #[test]
    fn a_native_bucket_mode_reports_its_kms_key() {
        let arn = "arn:aws:kms:eu-central-1:123456789012:key/1234abcd-12ab-34cd-56ef-1234567890ab";
        let c = Config::from_yaml_str(&format!(
            r#"
storage:
  backends:
    - name: aws-dr
      type: s3
      region: eu-central-1
      access_key_id: AKIAEXAMPLE
      secret_access_key: example-secret
  buckets:
    db-archive: {{ backend: aws-dr, encryption: {{ mode: sse-kms, kms_key_id: "{arn}" }} }}
"#
        ))
        .unwrap();
        let e = eff(&c, "db-archive", None).unwrap();
        assert_eq!((e.mode.as_str(), e.source), ("sse-kms", "bucket"));
        assert_eq!(e.kms_key_id.as_deref(), Some(arn));
        assert_eq!(e.key_id, None);
        assert!(e.encrypts && !e.reencrypt);
        assert_eq!(
            e.bucket_modes,
            vec!["none", "aes256-gcm-proxy", "sse-kms", "sse-s3"]
        );
    }

    #[test]
    fn a_route_to_an_undefined_backend_has_no_answer() {
        let c = cfg("{ backend: gone }");
        assert!(eff(&c, "db-archive", None).is_none());
    }
}
