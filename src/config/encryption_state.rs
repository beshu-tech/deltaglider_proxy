// SPDX-License-Identifier: BUSL-1.1

//! The write encryption of a bucket as a value (issue #116 P3): what the
//! audit, the downgrade gate and the multi-instance witness compare.
//!
//! * [`WriteEncryption`]: the mode and the PUBLIC id of the key that new
//!   writes use. Never key material, never a value derived from a key
//!   beyond the key id that every object already carries.
//! * [`Config::encryption_changes`]: every subject (a configured bucket,
//!   or a backend for the buckets the config does not name) whose write
//!   encryption an apply changes. THE one list: the transition audits it
//!   and the downgrade gate judges it.
//! * [`Config::unconfirmed_encryption_downgrades`]: the gate. A change that
//!   makes a subject store plaintext where it encrypted needs the
//!   subject in the request's confirmation.

use super::*;

/// The mode and the public key id of a write encryption.
#[derive(Debug, Clone, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub struct WriteEncryption {
    /// The YAML `mode:` tag.
    pub mode: String,
    /// The proxy key id (`aes256-gcm-proxy`) or the `kms_key_id`
    /// (`sse-kms`); `None` for `none`, `sse-s3`, and a proxy mode with no
    /// key (every write is refused then).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key_id: Option<String>,
    /// The key check value of a proxy key ([`key_check_value`]): two
    /// configs with one key id and different key bytes differ here. It is
    /// the key's v2 fingerprint (issue #120).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kcv: Option<String>,
    /// Objects show the backend's stored ETag, not the MD5 (proxy mode).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub opaque_etag: bool,
}

/// The key check value of a proxy key: its v2 fingerprint in hex (8
/// bytes of an HKDF expansion of the key). It tells two keys apart and
/// reveals nothing practical about a random 256-bit key. Every v2 object
/// carries the same value, so the witness and the objects agree.
pub fn key_check_value(key: &crate::storage::EncryptionKey) -> String {
    hex::encode(crate::storage::encrypting::v2::SiteKey::new(key).fingerprint())
}

impl WriteEncryption {
    /// The write encryption of `enc`, whose keys resolve to `keys` (see
    /// `resolve_site_keys`).
    pub(crate) fn of(enc: &BackendEncryptionConfig, keys: &SiteKeys) -> Self {
        let primary = match &keys.primary {
            Some(Ok(k)) => Some(k),
            _ => None,
        };
        let (key_id, kcv) = match enc {
            BackendEncryptionConfig::Aes256GcmProxy { .. } => (
                primary.map(|k| k.key_id.clone()),
                primary.map(|k| key_check_value(&k.key)),
            ),
            BackendEncryptionConfig::SseKms { kms_key_id, .. } => (Some(kms_key_id.clone()), None),
            BackendEncryptionConfig::None { .. } | BackendEncryptionConfig::SseS3 { .. } => {
                (None, None)
            }
        };
        Self {
            mode: enc.mode_tag().to_string(),
            key_id,
            kcv,
            opaque_etag: enc.opaque_etag(),
        }
    }

    /// A proxy mode with no usable key: every write is refused.
    pub fn refuses_writes(&self) -> bool {
        self.mode == "aes256-gcm-proxy" && self.key_id.is_none()
    }

    /// False only for plaintext writes (`mode: none`). A proxy mode with no
    /// key counts as encrypting: its writes are refused, never plaintext.
    pub fn encrypts(&self) -> bool {
        self.mode != "none"
    }

    /// `mode (key id 'x')`, for messages and audit targets.
    pub fn describe(&self) -> String {
        let base = match &self.key_id {
            Some(id) => format!("{} (key id '{id}')", self.mode),
            None => self.mode.clone(),
        };
        if self.opaque_etag {
            format!("{base}, opaque ETag")
        } else {
            base
        }
    }
}

/// How a subject's write encryption changes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EncryptionChangeKind {
    /// Plaintext → encrypting, or one encrypting mode → another.
    Set,
    /// Encrypting → plaintext: a downgrade.
    Cleared,
    /// Same mode, another key id.
    KeyRotated,
}

impl EncryptionChangeKind {
    /// The audit action of this change.
    pub fn audit_action(self) -> &'static str {
        match self {
            Self::Set => "bucket_encryption_set",
            Self::Cleared => "bucket_encryption_cleared",
            Self::KeyRotated => "bucket_encryption_key_rotated",
        }
    }
}

/// The subject of an encryption change: what a confirmation header names.
/// Its [`Display`](std::fmt::Display) form is the wire string (the
/// confirmation header values, the error and audit texts).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum Subject {
    /// Every bucket on this backend that the config does not name:
    /// `backend:<name>` (S3 bucket names never hold `:`, so it never
    /// collides with a bucket).
    Backend(String),
    /// The buckets that no config names and that follow the default route:
    /// [`DEFAULT_ROUTE_SUBJECT`].
    DefaultRoute,
    /// A configured bucket: its name.
    Bucket(String),
}

impl Subject {
    /// The bucket, for a bucket subject.
    pub fn bucket(&self) -> Option<&str> {
        match self {
            Self::Bucket(b) => Some(b),
            _ => None,
        }
    }
}

impl std::fmt::Display for Subject {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Backend(name) => write!(f, "backend:{name}"),
            Self::DefaultRoute => f.write_str(DEFAULT_ROUTE_SUBJECT),
            Self::Bucket(name) => f.write_str(name),
        }
    }
}

/// What a refused downgrade names: a bucket, a backend or the default route.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DowngradeKind {
    Bucket,
    Backend,
    DefaultRoute,
}

/// One downgrade that a change makes and no confirmation covers. The
/// refusal body carries these as `encryption_downgrades`, so a client
/// never parses the message text.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct EncryptionDowngrade {
    /// The subject (display).
    pub subject: String,
    /// The confirmation token: the subject, percent-encoded outside `[A-Za-z0-9._:-]`.
    pub token: String,
    /// A storage row of the same change covers the subject: its old objects are not called kept.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub served_elsewhere: bool,
    pub kind: DowngradeKind,
    /// The bucket or backend name; absent for the default route.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// How the subject encrypted before (key ids only).
    pub before: String,
}

impl EncryptionDowngrade {
    fn of(c: &EncryptionChange) -> Self {
        let (kind, name) = match &c.subject {
            Subject::Bucket(b) => (DowngradeKind::Bucket, Some(b.clone())),
            Subject::Backend(n) => (DowngradeKind::Backend, Some(n.clone())),
            Subject::DefaultRoute => (DowngradeKind::DefaultRoute, None),
        };
        Self {
            subject: c.subject.to_string(),
            token: super::encode_token(&c.subject.to_string()),
            served_elsewhere: false,
            kind,
            name,
            before: c.before.describe(),
        }
    }

    /// The refusal sentence of this downgrade (the CLI and logs read it).
    pub fn message(&self) -> String {
        let what = match (&self.kind, &self.name) {
            (DowngradeKind::Bucket, Some(b)) => format!("bucket '{b}'"),
            (DowngradeKind::Backend, Some(n)) => {
                format!("every bucket on backend '{n}' without its own encryption block")
            }
            _ => "every bucket that the config does not name (they follow the default \
                  backend)"
                .to_string(),
        };
        format!(
            "this change makes {what} store new objects in plaintext (it encrypted with \
             {} before). A downgrade needs an explicit confirmation: send the change again \
             with the header `X-DGP-Confirm-Encryption-Downgrade: {}` (`config apply \
             --confirm-encryption-downgrade {}`).{}",
            self.before,
            self.token,
            self.token,
            if self.served_elsewhere {
                " Objects stored before may not be readable after this change: see the storage rows"
            } else {
                " Objects stored before keep their encryption"
            }
        )
    }
}

/// One subject whose write encryption a config change changes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EncryptionChange {
    /// The confirmation token of a gated change.
    pub subject: Subject,
    pub before: WriteEncryption,
    pub after: WriteEncryption,
    pub kind: EncryptionChangeKind,
    /// A bucket subject that inherits the encryption of one backend in
    /// both configs: that backend. The backend's own subject covers it.
    pub follows_backend: Option<String>,
}

impl EncryptionChange {
    /// The audit target: `<subject>: <before> -> <after>`. Key ids only.
    pub fn audit_target(&self) -> String {
        format!(
            "{}: {} -> {}",
            self.subject,
            self.before.describe(),
            self.after.describe()
        )
    }

    /// True when `confirmed` names this change's subject.
    fn confirmed_by(&self, confirmed: &[String]) -> bool {
        confirmed.contains(&self.subject.to_string())
    }

    /// True when a backend change in `changes` that `covers` accepts covers
    /// this bucket change (see [`Self::follows_backend`]).
    fn covered_by(
        &self,
        changes: &[EncryptionChange],
        covers: impl Fn(&EncryptionChange) -> bool,
    ) -> bool {
        let Some(backend) = &self.follows_backend else {
            return false;
        };
        changes
            .iter()
            .any(|c| matches!(&c.subject, Subject::Backend(n) if n == backend) && covers(c))
    }
}

/// The subject of the buckets that no config names and that follow the
/// default route (`default_backend`).
pub const DEFAULT_ROUTE_SUBJECT: &str = "route:default";

/// The request header that confirms a downgrade: subjects, comma-separated.
/// `config apply --confirm-encryption-downgrade <subject>` sends it.
pub const CONFIRM_ENCRYPTION_DOWNGRADE_HEADER: &str = "x-dgp-confirm-encryption-downgrade";

/// Pure: the subjects that `headers` confirm in `header`.
pub(crate) fn confirmed_subjects(
    headers: Option<&axum::http::HeaderMap>,
    header: &str,
) -> Vec<String> {
    headers
        .into_iter()
        .flat_map(|h| h.get_all(header))
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(','))
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .map(super::decode_token)
        .collect()
}

/// Pure: the downgrade subjects that `headers` confirm.
pub(crate) fn confirmed_downgrades(headers: Option<&axum::http::HeaderMap>) -> Vec<String> {
    confirmed_subjects(headers, CONFIRM_ENCRYPTION_DOWNGRADE_HEADER)
}

/// The encryption of one backend's own site.
struct BackendSite {
    write: WriteEncryption,
}

/// Pure: the kind of a change from `before` to `after`, `None` when equal.
fn change_kind(before: &WriteEncryption, after: &WriteEncryption) -> Option<EncryptionChangeKind> {
    if before == after {
        None
    } else if before.encrypts() && !after.encrypts() {
        Some(EncryptionChangeKind::Cleared)
    } else if before.mode == after.mode
        && (before.key_id != after.key_id || before.kcv != after.kcv)
    {
        Some(EncryptionChangeKind::KeyRotated)
    } else {
        Some(EncryptionChangeKind::Set)
    }
}

/// Pure: does a bucket whose write encryption goes from `before` to
/// `after` start a conversion? `None` = the old config does not resolve
/// the bucket. Yes when `after` encrypts with a usable proxy key (it
/// refuses unsealed objects outside a conversion window), and `before`
/// could have stored plaintext that a client reads: any other mode
/// (plaintext, native SSE, a proxy mode with no key). A key rotation
/// starts none.
pub fn starts_conversion(before: Option<&WriteEncryption>, after: &WriteEncryption) -> bool {
    let proxy_key = |w: &WriteEncryption| w.mode == "aes256-gcm-proxy" && !w.refuses_writes();
    proxy_key(after) && !before.is_some_and(proxy_key)
}

/// Pure: does a bucket stop encrypting with a proxy key from `before` to
/// `after` (write encryptions)? Its conversion marker, if any, then
/// closes: a later start must not find a window with an old cutoff.
pub fn stops_encryption(before: Option<&WriteEncryption>, after: Option<&WriteEncryption>) -> bool {
    let proxy_key = |w: &WriteEncryption| w.mode == "aes256-gcm-proxy" && !w.refuses_writes();
    before.is_some_and(proxy_key) && !after.is_some_and(proxy_key)
}

impl Config {
    /// The write encryption of the bucket at `place`, or `None` when it
    /// routes to an undefined backend.
    pub fn write_encryption_at(&self, place: &super::BucketPlace) -> Option<WriteEncryption> {
        self.encryption_of(place).map(|e| e.write_encryption())
    }

    /// The encryption of each backend's own site (what a bucket that the
    /// config does not name writes with), by backend name.
    fn backend_sites(&self) -> std::collections::BTreeMap<String, BackendSite> {
        self.encryption_sites()
            .into_iter()
            .filter_map(|(site, enc)| {
                let name = match &site {
                    EncryptionSite::Backend(name) => name.clone(),
                    _ => return None,
                };
                let keys = resolve_site_keys(KeyScope::Backend(&name), enc);
                let site = BackendSite {
                    write: WriteEncryption::of(enc, &keys),
                };
                Some((name, site))
            })
            .collect()
    }

    /// Every subject whose write encryption changes from `old` to `self`:
    /// each backend that both configs define (for the buckets the config
    /// does not name), then each bucket that either config names (its
    /// override, its route and its backend all count). Migrate's transient
    /// routes are internal and skipped. THE list that the transition
    /// audits and the gates judge.
    pub fn encryption_changes(&self, old: &Config) -> Vec<EncryptionChange> {
        let mut out = Vec::new();
        let (before, after) = (old.backend_sites(), self.backend_sites());
        for (name, b) in &before {
            let Some(a) = after.get(name) else { continue };
            if let Some(kind) = change_kind(&b.write, &a.write) {
                out.push(EncryptionChange {
                    subject: Subject::Backend(name.clone()),
                    before: b.write.clone(),
                    after: a.write.clone(),
                    kind,
                    follows_backend: None,
                });
            }
        }
        // The buckets that no config names follow the default route: a new
        // default backend changes their encryption with no backend subject.
        let (od, nd) = (old.default_backend_name(), self.default_backend_name());
        if od != nd {
            if let (Some(b), Some(a)) = (before.get(&od), after.get(&nd)) {
                if let Some(kind) = change_kind(&b.write, &a.write) {
                    out.push(EncryptionChange {
                        subject: Subject::DefaultRoute,
                        before: b.write.clone(),
                        after: a.write.clone(),
                        kind,
                        follows_backend: None,
                    });
                }
            }
        }
        let names: std::collections::BTreeSet<&String> =
            self.buckets.keys().chain(old.buckets.keys()).collect();
        for name in names {
            if name.starts_with(crate::maintenance::migrate::TRANSIENT_PREFIX) {
                continue;
            }
            // The new side at the backend that will serve the bucket's objects (F6), not the default.
            let serving = self.serving_backend_after(old, name);
            let (Some(b), Some(a)) = (
                old.fixed_encryption(name),
                serving
                    .as_deref()
                    .and_then(|b| super::BucketPlace::recorded(self, name, b))
                    .and_then(|p| self.encryption_of(&p)),
            ) else {
                continue;
            };
            let (wb, wa) = (b.write_encryption(), a.write_encryption());
            if let Some(kind) = change_kind(&wb, &wa) {
                let follows_backend = (!b.from_bucket && !a.from_bucket && a.backend == b.backend)
                    .then(|| a.backend.clone());
                out.push(EncryptionChange {
                    subject: Subject::Bucket(name.clone()),
                    before: wb,
                    after: wa,
                    kind,
                    follows_backend,
                });
            }
        }
        out
    }

    /// The listed buckets (`(name, backend that holds it)`) whose stored
    /// objects may be plaintext that `self` no longer serves: an apply
    /// from `old` to `self` starts their conversion (marker + re-encrypt
    /// job, `docs/plan/encryption-conversion-marker.md` section 4). See
    /// [`starts_conversion`]. Migrate's transient routes are internal.
    pub fn buckets_starting_conversion<'p>(
        &self,
        old: &Config,
        listed: &'p [super::BucketPlace],
    ) -> Vec<&'p super::BucketPlace> {
        listed
            .iter()
            .filter(|p| {
                !p.bucket()
                    .starts_with(crate::maintenance::migrate::TRANSIENT_PREFIX)
            })
            .filter(|p| {
                let Some(after) = self.write_encryption_at(p) else {
                    return false;
                };
                starts_conversion(old.write_encryption_at(p).as_ref(), &after)
            })
            .collect()
    }

    /// The `listed` buckets (name, the backend that holds it) that this
    /// config stops encrypting with a proxy key, compared with `old`
    /// (`stops_encryption`): an apply closes their conversion markers.
    pub fn buckets_stopping_encryption(
        &self,
        old: &Config,
        listed: &[super::BucketPlace],
    ) -> Vec<String> {
        listed
            .iter()
            .filter(|p| {
                !p.bucket()
                    .starts_with(crate::maintenance::migrate::TRANSIENT_PREFIX)
            })
            .filter(|p| {
                stops_encryption(
                    old.write_encryption_at(p).as_ref(),
                    self.write_encryption_at(p).as_ref(),
                )
            })
            .map(|p| p.bucket().to_string())
            .collect()
    }

    /// The backends that must list their buckets before an apply from `old`
    /// plans its conversions: a bucket held there could start or stop one.
    pub fn backends_that_must_list(&self, old: &Config) -> std::collections::BTreeSet<String> {
        // "" stands for every bucket that neither config names.
        let mut names = std::collections::BTreeSet::from([String::new()]);
        for cfg in [self, old] {
            for name in cfg.buckets.keys() {
                names.insert(name.clone());
                if let Some((_, real)) = cfg.bucket_storage(name) {
                    names.insert(real);
                }
            }
        }
        let moves = |p: &super::BucketPlace| {
            let (before, after) = (old.write_encryption_at(p), self.write_encryption_at(p));
            after
                .as_ref()
                .is_some_and(|a| starts_conversion(before.as_ref(), a))
                || stops_encryption(before.as_ref(), after.as_ref())
        };
        self.backends
            .iter()
            .map(|b| b.name.to_string())
            .filter(|backend| {
                names.iter().any(|n| {
                    use super::BucketPlace;
                    match (BucketPlace::fixed(self, n), BucketPlace::fixed(old, n)) {
                        // Fixed alike in both: only its own backend lists it.
                        (Some(a), Some(b))
                            if (a.backend(), a.real_bucket()) == (b.backend(), b.real_bucket()) =>
                        {
                            a.backend() == backend.as_str() && moves(&a)
                        }
                        _ => BucketPlace::recorded(self, n, backend).is_some_and(|p| moves(&p)),
                    }
                })
            })
            .collect()
    }

    /// The downgrade gate: one error per change from `old` that makes a
    /// subject store plaintext where it encrypted, unless `confirmed` names
    /// the subject. A bucket that inherits its backend's encryption in both
    /// configs, on the same backend, is covered by that backend's subject.
    /// `None` = not gated (a background change: the migrate start
    /// confirmed its own downgrade).
    pub fn unconfirmed_encryption_downgrades(
        &self,
        old: &Config,
        confirmed: Option<&[String]>,
    ) -> Vec<EncryptionDowngrade> {
        let Some(confirmed) = confirmed else {
            return Vec::new();
        };
        let cleared = |c: &EncryptionChange| c.kind == EncryptionChangeKind::Cleared;
        let changes = self.encryption_changes(old);
        changes
            .iter()
            .filter(|c| cleared(c))
            .filter(|c| !(c.confirmed_by(confirmed) || c.covered_by(&changes, cleared)))
            .map(EncryptionDowngrade::of)
            .collect()
    }

    /// Where a change from `old` to `self` makes the proxy encrypt with a
    /// key on a backend, so the proxy will rewrite objects there (a
    /// conversion or a key rotation): those backends need atomic writes
    /// (`docs/plan/encryption-needs-atomic-writes.md`, N2). One entry per
    /// backend and per configured bucket that starts or changes proxy
    /// encryption, or moves to another backend with it:
    ///
    /// - a backend whose own site encrypts with a proxy key in `self` and
    ///   wrote otherwise in `old` (or did not exist);
    /// - the new default backend, when the default route changes to a
    ///   backend whose own site encrypts with a proxy key;
    /// - a configured bucket that encrypts with a proxy key in `self` and
    ///   wrote otherwise, or lived on another backend, in `old`.
    ///
    /// Native SSE (`sse-s3`, `sse-kms`) is not in it: the backend encrypts
    /// those objects itself, and the proxy neither converts nor rotates
    /// them (the re-encrypt job refuses SSE modes). A proxy mode without a
    /// key refuses writes, so it rewrites nothing either. Migrate's
    /// transient routes are internal and skipped.
    pub fn atomic_write_targets(&self, old: &Config) -> Vec<AtomicWriteTarget> {
        let proxy_key = |w: &WriteEncryption| w.mode == PROXY_MODE && !w.refuses_writes();
        let mut out = Vec::new();
        let (before, after) = (old.backend_sites(), self.backend_sites());
        for (name, a) in &after {
            if proxy_key(&a.write) && before.get(name).is_none_or(|b| b.write != a.write) {
                out.push(AtomicWriteTarget {
                    backend: name.clone(),
                    bucket: None,
                });
            }
        }
        let nd = self.default_backend_name();
        if old.default_backend_name() != nd
            && after.get(&nd).is_some_and(|a| proxy_key(&a.write))
            && !out.iter().any(|t| t.backend == nd)
        {
            out.push(AtomicWriteTarget {
                backend: nd,
                bucket: None,
            });
        }
        for name in self.buckets.keys() {
            if name.starts_with(crate::maintenance::migrate::TRANSIENT_PREFIX) {
                continue;
            }
            let Some(a) = self.fixed_encryption(name) else {
                continue;
            };
            let wa = a.write_encryption();
            if !proxy_key(&wa) {
                continue;
            }
            let unchanged = old
                .fixed_encryption(name)
                .is_some_and(|b| b.backend == a.backend && b.write_encryption() == wa);
            if !unchanged {
                out.push(AtomicWriteTarget {
                    backend: a.backend.clone(),
                    bucket: Some(name.clone()),
                });
            }
        }
        out
    }

    /// The buckets that encrypt with the proxy (`aes256-gcm-proxy`, with or
    /// without a usable key), by the backend that stores them: the read-only
    /// rule of N2 needs atomic writes there. Configured buckets by name
    /// (lowercase; migrate's transient routes skipped), and the default
    /// backend for every bucket that the config does not name, when its own
    /// site encrypts with the proxy.
    pub fn proxy_encrypted_storage(&self) -> ProxyEncryptedStorage {
        let proxy = |w: &WriteEncryption| w.mode == PROXY_MODE;
        let mut buckets = std::collections::BTreeMap::new();
        for name in self.buckets.keys() {
            if name.starts_with(crate::maintenance::migrate::TRANSIENT_PREFIX) {
                continue;
            }
            if let Some(e) = self.fixed_encryption(name) {
                if proxy(&e.write_encryption()) {
                    buckets.insert(name.to_ascii_lowercase(), e.backend.clone());
                }
            }
        }
        let sites = self
            .backend_sites()
            .into_iter()
            .filter(|(_, s)| proxy(&s.write))
            .map(|(n, _)| n)
            .collect();
        ProxyEncryptedStorage {
            // A bucket that the router places counts as one the config does not name.
            configured: self
                .buckets
                .keys()
                .filter(|b| super::BucketPlace::fixed(self, b).is_some())
                .map(|b| b.to_ascii_lowercase())
                .collect(),
            buckets,
            default_backend: self.default_backend_name(),
            sites,
        }
    }
}

/// The YAML tag of proxy encryption.
const PROXY_MODE: &str = "aes256-gcm-proxy";

/// One place where a config change makes the proxy encrypt with a key
/// ([`Config::atomic_write_targets`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AtomicWriteTarget {
    /// The backend that stores the objects.
    pub backend: String,
    /// The configured bucket, or `None` for the backend's own site (the
    /// buckets that the config does not name).
    pub bucket: Option<String>,
}

/// The output of [`Config::proxy_encrypted_storage`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProxyEncryptedStorage {
    /// Every configured bucket name, lowercase.
    pub configured: std::collections::BTreeSet<String>,
    /// Configured bucket (lowercase) that encrypts with the proxy → its
    /// backend.
    pub buckets: std::collections::BTreeMap<String, String>,
    /// Where a bucket that the config does not name goes when no listing
    /// placed it on another backend.
    pub default_backend: String,
    /// The backends whose own site encrypts with the proxy: every bucket
    /// that the config does not name on them encrypts.
    pub sites: std::collections::BTreeSet<String>,
}

impl ProxyEncryptedStorage {
    /// The backend whose atomic writes `bucket` needs, or `None` when the
    /// bucket does not encrypt with the proxy. `held_by`: the backend that
    /// the storage listing or the router found the bucket on (a bucket that
    /// the config does not name may live on a backend other than the
    /// default); a configured bucket ignores it.
    pub fn backend_of(&self, bucket: &str, held_by: Option<&str>) -> Option<&str> {
        let key = bucket.to_ascii_lowercase();
        if self.configured.contains(&key) {
            return self.buckets.get(&key).map(String::as_str);
        }
        let backend = held_by.unwrap_or(&self.default_backend);
        self.sites.get(backend).map(String::as_str)
    }

    /// Every backend that stores a bucket that encrypts with the proxy.
    pub fn backends(&self) -> std::collections::BTreeSet<&str> {
        self.buckets
            .values()
            .chain(&self.sites)
            .map(String::as_str)
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const KA: &str = "1111111111111111111111111111111111111111111111111111111111111111";
    const KB: &str = "2222222222222222222222222222222222222222222222222222222222222222";

    fn cfg(local_enc: &str, buckets: &str) -> Config {
        Config::from_yaml_str(&format!(
            "storage:\n  backends:\n    - name: local-disk\n      type: filesystem\n      path: /tmp/dgp-enc-state-a\n{local_enc}    - name: hetzner-fsn1\n      type: filesystem\n      path: /tmp/dgp-enc-state-b\n  default_backend: local-disk\n  buckets:\n{buckets}"
        ))
        .unwrap()
    }

    trait WithDefault {
        fn with_default(self, name: &str) -> Config;
    }
    impl WithDefault for Config {
        fn with_default(mut self, name: &str) -> Config {
            self.default_backend = Some(name.to_string());
            self
        }
    }

    fn aes(key: &str, id: &str) -> String {
        format!("{{ mode: aes256-gcm-proxy, key: \"{key}\", key_id: {id} }}")
    }

    fn local_aes(key: &str, id: &str) -> String {
        format!("      encryption: {}\n", aes(key, id))
    }

    #[test]
    fn changes_are_set_cleared_or_rotated() {
        let none = cfg("", "    releases: { backend: local-disk }\n");
        let a = cfg(
            "",
            &format!(
                "    releases: {{ backend: local-disk, encryption: {} }}\n",
                aes(KA, "rel-a")
            ),
        );
        let b = cfg(
            "",
            &format!(
                "    releases: {{ backend: local-disk, encryption: {} }}\n",
                aes(KB, "rel-b")
            ),
        );
        let kinds = |new: &Config, old: &Config| {
            new.encryption_changes(old)
                .into_iter()
                .map(|c| (c.subject.to_string(), c.kind))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            kinds(&a, &none),
            vec![("releases".into(), EncryptionChangeKind::Set)]
        );
        assert_eq!(
            kinds(&b, &a),
            vec![("releases".into(), EncryptionChangeKind::KeyRotated)]
        );
        assert_eq!(
            kinds(&none, &a),
            vec![("releases".into(), EncryptionChangeKind::Cleared)]
        );
        assert!(kinds(&a, &a).is_empty());
        let c = &a.encryption_changes(&none)[0];
        assert_eq!(
            c.audit_target(),
            "releases: none -> aes256-gcm-proxy (key id 'rel-a')"
        );
        assert!(!c.audit_target().contains(KA));
    }

    /// Every downgrade path: `mode: none`, the override removed onto a
    /// plaintext backend, a route to a plaintext backend, and the backend's
    /// own downgrade (one confirmation covers its inheriting buckets).
    #[test]
    fn every_downgrade_needs_its_confirmation() {
        let over = format!(
            "    releases: {{ backend: local-disk, encryption: {} }}\n",
            aes(KA, "rel-a")
        );
        let old = cfg("", &over);
        let gate = |new: &Config, old: &Config, ok: &[&str]| {
            let ok: Vec<String> = ok.iter().map(|s| s.to_string()).collect();
            new.unconfirmed_encryption_downgrades(old, Some(&ok))
        };
        // mode: none.
        let none = cfg(
            "",
            "    releases: { backend: local-disk, encryption: { mode: none, legacy_key: \"1111111111111111111111111111111111111111111111111111111111111111\", legacy_key_id: rel-a } }\n",
        );
        let errs = gate(&none, &old, &[]);
        assert_eq!(errs.len(), 1, "{errs:?}");
        assert!(errs[0]
            .message()
            .contains("X-DGP-Confirm-Encryption-Downgrade: releases"));
        assert!(gate(&none, &old, &["releases"]).is_empty());
        assert!(gate(&none, &old, &["downloads"]).len() == 1);
        // Override removed: the bucket falls back to plaintext local-disk.
        let removed = cfg("", "    releases: { backend: local-disk }\n");
        assert_eq!(gate(&removed, &old, &[]).len(), 1);
        // A route to a plaintext backend, from an encrypting one.
        let enc_backend = cfg(
            &local_aes(KA, "local-a"),
            "    releases: { backend: local-disk }\n",
        );
        let moved = cfg(
            &local_aes(KA, "local-a"),
            "    releases: { backend: hetzner-fsn1 }\n",
        );
        assert_eq!(gate(&moved, &enc_backend, &[]).len(), 1);
        // The backend's own downgrade: `backend:local-disk` covers releases.
        let plain_backend = cfg("", "    releases: { backend: local-disk }\n");
        let errs = gate(&plain_backend, &enc_backend, &[]);
        assert_eq!(errs.len(), 1, "{errs:?}");
        assert!(errs[0].message().contains("backend:local-disk"), "{errs:?}");
        assert!(gate(&plain_backend, &enc_backend, &["backend:local-disk"]).is_empty());
        // An upgrade and a rotation need nothing.
        assert!(gate(&old, &removed, &[]).is_empty());
        // A background change is not gated here.
        assert!(none
            .unconfirmed_encryption_downgrades(&old, None)
            .is_empty());
    }

    /// Review of P3: the buckets that no config names had no subject, so a
    /// new default backend passed with no change and no gate.
    #[test]
    fn the_default_route_is_a_subject() {
        let enc_default = cfg(
            &local_aes(KA, "local-a"),
            "    releases: { backend: local-disk }\n",
        )
        .with_default("local-disk");
        let plain_default = enc_default.clone().with_default("hetzner-fsn1");
        let changes = plain_default.encryption_changes(&enc_default);
        assert!(
            changes
                .iter()
                .any(|c| c.subject == Subject::DefaultRoute
                    && c.kind == EncryptionChangeKind::Cleared),
            "{changes:?}"
        );
        let errs = plain_default.unconfirmed_encryption_downgrades(&enc_default, Some(&[]));
        assert!(
            errs.iter().any(|e| e.subject == "route:default"),
            "{errs:?}"
        );
        assert!(plain_default
            .unconfirmed_encryption_downgrades(&enc_default, Some(&["route:default".into()]))
            .is_empty());
        // One encrypted backend `default` → named plaintext backends.
        let only = Config::from_yaml_str(&format!(
            "storage:\n  backends:\n    - name: default\n      type: filesystem\n      path: /tmp/dgp-enc-state-s\n      encryption: {}\n",
            aes(KA, "single-a")
        ))
        .unwrap();
        let named = cfg("", "    releases: { backend: local-disk }\n");
        let errs = named.unconfirmed_encryption_downgrades(&only, Some(&[]));
        assert!(
            errs.iter().any(|e| e.subject == "route:default"),
            "{errs:?}"
        );
    }

    /// Two configs with one key id and different key bytes differ (KCV).
    #[test]
    fn the_key_check_value_tells_keys_apart() {
        let a = cfg(
            "",
            &format!(
                "    releases: {{ backend: local-disk, encryption: {} }}\n",
                aes(KA, "rel")
            ),
        );
        let b = cfg(
            "",
            &format!(
                "    releases: {{ backend: local-disk, encryption: {} }}\n",
                aes(KB, "rel")
            ),
        );
        let (wa, wb) = (
            a.fixed_encryption("releases").unwrap().write_encryption(),
            b.fixed_encryption("releases").unwrap().write_encryption(),
        );
        assert_eq!(wa.key_id, wb.key_id);
        assert_ne!(wa, wb);
        assert_eq!(wa.kcv.as_deref().map(str::len), Some(16));
        assert!(!wa.kcv.as_deref().unwrap().contains(&KA[..16]));
    }

    fn w(mode: &str, key_id: Option<&str>) -> WriteEncryption {
        WriteEncryption {
            mode: mode.into(),
            key_id: key_id.map(str::to_string),
            kcv: None,
            opaque_etag: false,
        }
    }

    /// The truth table of [`starts_conversion`]: only a change to a usable
    /// proxy key, from a form that a client could read plaintext in.
    #[test]
    fn a_conversion_starts_where_plaintext_history_becomes_unreadable() {
        let aes = w("aes256-gcm-proxy", Some("a"));
        let aes_b = w("aes256-gcm-proxy", Some("b"));
        let keyless = w("aes256-gcm-proxy", None);
        let none = w("none", None);
        let sse = w("sse-s3", None);
        // Plaintext, native SSE, a keyless proxy, or nothing before.
        for before in [Some(&none), Some(&sse), Some(&keyless), None] {
            assert!(starts_conversion(before, &aes), "{before:?}");
        }
        // A rotation, and the same key again, start none.
        assert!(!starts_conversion(Some(&aes), &aes_b));
        assert!(!starts_conversion(Some(&aes), &aes));
        // After: no usable proxy key.
        for after in [&none, &sse, &keyless] {
            assert!(!starts_conversion(Some(&none), after));
        }
    }

    /// The truth table of [`stops_encryption`]: from a usable proxy key to
    /// anything else.
    #[test]
    fn a_marker_closes_where_the_proxy_key_goes_away() {
        let aes = w("aes256-gcm-proxy", Some("a"));
        let aes_b = w("aes256-gcm-proxy", Some("b"));
        let keyless = w("aes256-gcm-proxy", None);
        let none = w("none", None);
        let sse = w("sse-s3", None);
        for after in [Some(&none), Some(&sse), Some(&keyless), None] {
            assert!(stops_encryption(Some(&aes), after), "{after:?}");
        }
        // A rotation keeps the window; plaintext before stops nothing.
        assert!(!stops_encryption(Some(&aes), Some(&aes_b)));
        assert!(!stops_encryption(Some(&aes), Some(&aes)));
        for before in [Some(&none), Some(&sse), Some(&keyless), None] {
            assert!(!stops_encryption(before, Some(&none)), "{before:?}");
        }
    }

    /// Only a backend where a held bucket could start or stop a conversion
    /// must list its buckets for the apply.
    #[test]
    fn only_a_backend_whose_buckets_may_convert_must_list() {
        let set = |v: &[&str]| -> std::collections::BTreeSet<String> {
            v.iter().map(|s| s.to_string()).collect()
        };
        let pinned = "    downloads: { backend: hetzner-fsn1 }\n";
        let plain = cfg("", pinned);
        assert!(plain.backends_that_must_list(&plain).is_empty());
        let local = cfg(&local_aes(KA, "local-a"), pinned);
        assert_eq!(local.backends_that_must_list(&plain), set(&["local-disk"]));
        assert_eq!(plain.backends_that_must_list(&local), set(&["local-disk"]));
        // A rotation of the backend key moves nothing.
        let rotated = cfg(&local_aes(KB, "local-b"), pinned);
        assert!(rotated.backends_that_must_list(&local).is_empty());
        // A pinned bucket's own block: only its backend.
        let pinned_own = cfg(
            "",
            &format!(
                "    downloads: {{ backend: hetzner-fsn1, encryption: {} }}\n",
                aes(KB, "dl")
            ),
        );
        assert_eq!(
            pinned_own.backends_that_must_list(&plain),
            set(&["hetzner-fsn1"])
        );
        // An unpinned bucket's own block: any backend can hold that bucket.
        let own = cfg(
            "",
            &format!(
                "{pinned}    releases: {{ encryption: {} }}\n",
                aes(KB, "rel")
            ),
        );
        assert_eq!(
            own.backends_that_must_list(&plain),
            set(&["hetzner-fsn1", "local-disk"])
        );
    }

    /// The listed buckets that an apply converts: an own block, an
    /// inherited backend change, an unnamed bucket on the default backend;
    /// not a rotation.
    #[test]
    fn the_buckets_starting_conversion_follow_their_effective_encryption() {
        let names = "    releases: { backend: local-disk }\n    db-archive: { backend: local-disk }\n    downloads: { backend: hetzner-fsn1 }\n";
        let plain = cfg("", names);
        let listed: Vec<crate::config::BucketPlace> = [
            ("releases", "local-disk"),
            ("db-archive", "local-disk"),
            ("downloads", "hetzner-fsn1"),
            ("unnamed", "local-disk"),
        ]
        .iter()
        .map(|(b, h)| crate::config::BucketPlace::recorded(&plain, b, h).unwrap())
        .collect();
        let names_of = |v: Vec<&crate::config::BucketPlace>| -> Vec<String> {
            v.into_iter().map(|p| p.bucket().to_string()).collect()
        };
        // The backend starts to encrypt: every bucket on it that inherits.
        let backend = cfg(&local_aes(KA, "local-a"), names);
        assert_eq!(
            names_of(backend.buckets_starting_conversion(&plain, &listed)),
            ["releases", "db-archive", "unnamed"]
        );
        // A rotation of the backend key: none.
        let rotated = cfg(&local_aes(KB, "local-b"), names);
        assert!(rotated
            .buckets_starting_conversion(&backend, &listed)
            .is_empty());
        // One bucket's own block, on a plaintext backend.
        let own = cfg(
            "",
            &format!(
                "    releases: {{ backend: local-disk }}\n    db-archive: {{ backend: local-disk, encryption: {} }}\n    downloads: {{ backend: hetzner-fsn1 }}\n",
                aes(KB, "db")
            ),
        );
        assert_eq!(
            names_of(own.buckets_starting_conversion(&plain, &listed)),
            ["db-archive"]
        );
        // A bucket's `mode: none` block removed: it starts to inherit.
        let off = cfg(
            &local_aes(KA, "local-a"),
            "    releases: { backend: local-disk, encryption: { mode: none } }\n    db-archive: { backend: local-disk }\n    downloads: { backend: hetzner-fsn1 }\n",
        );
        assert_eq!(
            names_of(backend.buckets_starting_conversion(&off, &listed)),
            ["releases"]
        );
    }

    #[test]
    fn the_confirmation_header_parses_a_list() {
        let mut h = axum::http::HeaderMap::new();
        h.append(
            CONFIRM_ENCRYPTION_DOWNGRADE_HEADER,
            "releases, backend:local-disk".parse().unwrap(),
        );
        h.append(
            CONFIRM_ENCRYPTION_DOWNGRADE_HEADER,
            "db-archive".parse().unwrap(),
        );
        assert_eq!(
            confirmed_downgrades(Some(&h)),
            vec!["releases", "backend:local-disk", "db-archive"]
        );
        assert!(confirmed_downgrades(None).is_empty());
    }
}
