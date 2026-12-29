// SPDX-License-Identifier: BUSL-1.1

//! Per-bucket encryption at rest (issue #116): the config side.
//!
//! * [`EncryptionSite`] and the ONE visitor over every encryption config in
//!   a [`Config`] (each backend, each bucket override). Every secrets surface (redaction, preservation, backup,
//!   the apply diff) walks the config through it, so a site cannot be
//!   skipped (source guard `every_encryption_site_goes_through_the_visitor`).
//! * Where a bucket's writes land ([`Config::bucket_storage`]): the real
//!   bucket on a raw backend. The override belongs to that storage, so the
//!   engine looks it up by the real bucket name.
//! * The fatal rules of an override ([`Config::bucket_encryption_errors`])
//!   and the apply-time rules ([`Config::dropped_bucket_keys`],
//!   [`Config::bucket_encryption_notes`]).

use super::*;

/// Where one encryption config lives in a [`Config`].
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum EncryptionSite {
    /// `storage.backends[name].encryption`.
    Backend(String),
    /// `storage.buckets.<name>.encryption` (issue #116).
    Bucket(String),
}

impl EncryptionSite {
    /// The flat path of the site's encryption block (the label that
    /// `env_template` gives its fields).
    pub fn template_path(&self) -> String {
        match self {
            Self::Backend(name) => format!("/backends/[{name}]/encryption"),
            Self::Bucket(name) => format!("/buckets/{name}/encryption"),
        }
    }

    /// Operator-facing name, for messages.
    pub fn label(&self) -> String {
        match self {
            Self::Backend(name) => format!("backend '{name}'"),
            Self::Bucket(name) => format!("bucket '{name}'"),
        }
    }
}

/// The `encryption.mode` values that a bucket override accepts in this
/// release. The admin UI offers exactly these on the bucket card (the
/// response field `effective_encryption.bucket_modes`), so a mode that the
/// server learns to accept appears in the UI with no client change. The
/// test `bucket_modes_match_the_fatal_rules` ties this list to
/// [`Config::bucket_encryption_errors`].
pub const BUCKET_ENCRYPTION_MODES: &[&str] = &["none", "aes256-gcm-proxy", "sse-kms", "sse-s3"];

/// The most `previous_locations` that one bucket lists.
pub const MAX_PREVIOUS_LOCATIONS: usize = 4;

/// The native S3 modes: a filesystem backend refuses them on a bucket.
const NATIVE_MODES: &[&str] = &["sse-kms", "sse-s3"];

/// One bucket override with the storage it applies to.
#[derive(Debug, Clone)]
pub struct BucketOverride<'a> {
    /// The configured (virtual) bucket name.
    pub bucket: &'a str,
    /// The raw backend that stores the bucket.
    pub backend: String,
    /// The bucket name on that backend (the alias, else the name).
    pub real_bucket: String,
    pub config: &'a BackendEncryptionConfig,
}

impl Config {
    /// THE list of every encryption config in this config: every backend,
    /// every bucket override. Read-only visitor.
    pub fn encryption_sites(&self) -> Vec<(EncryptionSite, &BackendEncryptionConfig)> {
        let mut out: Vec<_> = self
            .backends
            .iter()
            .map(|b| (EncryptionSite::Backend(b.name.to_string()), &b.encryption))
            .collect();
        out.extend(self.buckets.iter().filter_map(|(name, p)| {
            p.encryption
                .as_ref()
                .map(|e| (EncryptionSite::Bucket(name.clone()), e))
        }));
        out
    }

    /// [`Self::encryption_sites`], mutable.
    pub fn encryption_sites_mut(&mut self) -> Vec<(EncryptionSite, &mut BackendEncryptionConfig)> {
        let mut out: Vec<_> = self
            .backends
            .iter_mut()
            .map(|b| {
                (
                    EncryptionSite::Backend(b.name.to_string()),
                    &mut b.encryption,
                )
            })
            .collect();
        out.extend(self.buckets.iter_mut().filter_map(|(name, p)| {
            p.encryption
                .as_mut()
                .map(|e| (EncryptionSite::Bucket(name.clone()), e))
        }));
        out
    }

    /// The bucket policies with every override's key material removed: the
    /// form an API response carries. The running config holds EXPANDED
    /// values, so a key that came from `${env:NAME}` is removed too (no
    /// reference is put back here; the export does that).
    /// `GET /config` hands the policies out on their own, outside the
    /// whole-config redactors. A migrate job's staging route is not listed.
    pub fn redacted_bucket_policies(
        &self,
    ) -> std::collections::BTreeMap<String, crate::bucket_policy::BucketPolicyConfig> {
        let mut out = self.buckets.clone();
        crate::maintenance::migrate::hide_transient_routes(&mut out);
        for enc in out.values_mut().filter_map(|p| p.encryption.as_mut()) {
            enc.redact_secrets();
        }
        out
    }

    /// The encryption config at `site`, if this config has that site.
    pub fn encryption_at(&self, site: &EncryptionSite) -> Option<&BackendEncryptionConfig> {
        match site {
            EncryptionSite::Backend(name) => self
                .backends
                .iter()
                .find(|b| &b.name == name)
                .map(|b| &b.encryption),
            EncryptionSite::Bucket(name) => {
                self.buckets.get(name).and_then(|p| p.encryption.as_ref())
            }
        }
    }

    /// The `(raw backend, real bucket)` that a CONFIGURED bucket's writes
    /// land on, when the config fixes it: with an explicit `backend:`, under
    /// the alias or the name. An unrouted bucket can live on any backend (the
    /// router probes), so only the one backend of a one-backend config is
    /// fixed for it, under the bucket's own name.
    pub fn bucket_storage(&self, bucket: &str) -> Option<(String, String)> {
        let name = bucket.to_ascii_lowercase();
        let policy = self.buckets.get(&name);
        if let [only] = self.backends.as_slice() {
            if policy.is_none_or(|p| p.backend.is_none()) {
                return Some((only.name.to_string(), name));
            }
        }
        let policy = policy?;
        let backend = policy.backend.clone()?;
        let real = policy.alias.clone().unwrap_or(name);
        Some((backend, real))
    }

    /// Every bucket override whose storage the config fixes (see
    /// [`Self::bucket_storage`]). An override without one is a fatal error
    /// (`Config::check_fatal`).
    pub fn bucket_encryption_overrides(&self) -> Vec<BucketOverride<'_>> {
        self.buckets
            .iter()
            .filter_map(|(name, p)| {
                let config = p.encryption.as_ref()?;
                let (backend, real_bucket) = self.bucket_storage(name)?;
                Some(BucketOverride {
                    bucket: name,
                    backend,
                    real_bucket,
                    config,
                })
            })
            .collect()
    }

    /// FATAL: an SSE-KMS `kms_key_id` that no KMS accepts, at every
    /// encryption site (backends and buckets; part of [`Self::check_fatal`]).
    pub(super) fn kms_key_id_errors(&self) -> Vec<String> {
        self.encryption_sites()
            .into_iter()
            .filter_map(|(site, enc)| match enc {
                BackendEncryptionConfig::SseKms { kms_key_id, .. } => {
                    kms_key_id_problem(kms_key_id).map(|p| format!("{}: {p}", site.label()))
                }
                _ => None,
            })
            .collect()
    }

    /// FATAL errors of the bucket overrides (part of [`Self::check_fatal`]):
    /// a config the proxy must never run with.
    pub(super) fn bucket_encryption_errors(&self) -> Vec<String> {
        let mut errors = Vec::new();
        let overrides: Vec<(&String, &BackendEncryptionConfig)> = self
            .buckets
            .iter()
            .filter_map(|(n, p)| p.encryption.as_ref().map(|e| (n, e)))
            .collect();
        if overrides.is_empty() {
            return errors;
        }
        // Multi-instance (config_sync_bucket) is allowed: the encryption
        // witness (`coordination::encryption_witness`) makes a node that
        // disagrees about a bucket refuse writes to it (issue #116 P3).
        for (bucket, enc) in &overrides {
            let at = format!("bucket '{bucket}'");
            match enc {
                // Native SSE needs S3: a filesystem backend would store the
                // bytes as they are (issue #116 P3).
                BackendEncryptionConfig::SseKms { .. } | BackendEncryptionConfig::SseS3 { .. } => {
                    let on_filesystem = self
                        .bucket_storage(bucket)
                        .and_then(|(backend, _)| self.backend_by_name(&backend))
                        .is_some_and(|def| matches!(def, BackendConfig::Filesystem { .. }));
                    if on_filesystem {
                        errors.push(format!(
                            "{at}: encryption mode '{}' is native S3 encryption, but the \
                             bucket is stored on a filesystem backend, which would store \
                             the bytes as they are. Use 'aes256-gcm-proxy' for this bucket, \
                             or store it on an S3 backend",
                            enc.mode_tag()
                        ));
                    }
                }
                BackendEncryptionConfig::Aes256GcmProxy { key_id, .. } => match key_id {
                    None => errors.push(format!(
                        "{at}: encryption.key_id is required on a bucket override. The id \
                             is stamped on every object, so it must not depend on a name; \
                             choose a stable id such as '{bucket}-2026'"
                    )),
                    Some(id) if !is_valid_key_id(id) => errors.push(format!(
                        "{at}: encryption.key_id='{id}' must match [A-Za-z0-9_.-]{{1,64}}"
                    )),
                    Some(_) => {}
                },
                BackendEncryptionConfig::None { .. } => {}
            }
            // A key that does not parse: THE key resolution's error (a
            // missing id is reported above and below, once).
            let site = resolve_site_keys(KeyScope::Bucket(bucket), enc);
            for (slot, has_id) in [
                (&site.primary, enc_has_key_id(enc)),
                (&site.legacy, enc.legacy_key_id().is_some()),
            ] {
                if let (Some(Err(e)), true) = (slot, has_id) {
                    errors.push(e.clone());
                }
            }
            if enc.legacy_key().is_some() {
                match enc.legacy_key_id() {
                    None => errors.push(format!(
                        "{at}: encryption.legacy_key needs an explicit legacy_key_id on a \
                         bucket override: the id that the objects written under that key carry"
                    )),
                    Some(id) if !is_valid_key_id(id) => errors.push(format!(
                        "{at}: encryption.legacy_key_id='{id}' must match [A-Za-z0-9_.-]{{1,64}}"
                    )),
                    Some(_) => {}
                }
            }
            if self.bucket_storage(bucket).is_none() {
                errors.push(format!(
                    "{at} sets its own encryption but has no `backend:`. With more than one \
                     backend, a bucket without a route can live on any backend, so the proxy cannot \
                     tell which storage the override applies to. Add `backend: <name>` to the \
                     bucket"
                ));
            }
        }
        errors.extend(self.alias_encryption_disagreements());
        errors.extend(self.bucket_key_id_collisions());
        errors
    }

    /// The fatal rules of `previous_locations`: only on a bucket's own
    /// block, bucket names only, never a live bucket of this config.
    pub(super) fn previous_location_errors(&self) -> Vec<String> {
        let mut errors = Vec::new();
        for named in &self.backends {
            if !named.encryption.previous_locations().is_empty() {
                errors.push(format!(
                    "backend '{}': encryption.previous_locations belongs to a bucket's own \
                     encryption block, not to a backend: on a backend it would let every \
                     bucket on it open the objects of the listed buckets",
                    named.name
                ));
            }
        }
        // Every name that a live bucket of this config answers to.
        let live: std::collections::BTreeSet<String> = self
            .buckets
            .keys()
            .flat_map(|n| {
                self.bucket_storage(n)
                    .map(|(_, real)| real)
                    .into_iter()
                    .chain(std::iter::once(n.clone()))
            })
            .collect();
        // Old name → the storages that list it (one bucket under two names is one storage).
        let mut listed_by: std::collections::BTreeMap<
            &str,
            std::collections::BTreeMap<(String, String), Vec<&str>>,
        > = Default::default();
        for (bucket, policy) in &self.buckets {
            let Some(enc) = &policy.encryption else {
                continue;
            };
            let list = enc.previous_locations();
            if list.is_empty() {
                continue;
            }
            let at = format!("bucket '{bucket}'");
            let own = self.bucket_storage(bucket).map(|(_, real)| real);
            if list.len() > MAX_PREVIOUS_LOCATIONS {
                errors.push(format!(
                    "{at}: encryption.previous_locations holds {} names, at most \
                     {MAX_PREVIOUS_LOCATIONS} are allowed",
                    list.len()
                ));
            }
            let mut seen = std::collections::BTreeSet::new();
            for name in list {
                if let Err(e) = crate::security::validate_bucket_name(name) {
                    errors.push(format!(
                        "{at}: encryption.previous_locations entry '{name}' is not a bucket \
                         name ({e}). It lists a bucket name only, no prefix"
                    ));
                    continue;
                }
                if !seen.insert(name.as_str()) {
                    errors.push(format!(
                        "{at}: encryption.previous_locations lists '{name}' twice"
                    ));
                }
                if own.as_deref() == Some(name.as_str()) {
                    errors.push(format!(
                        "{at}: encryption.previous_locations lists the bucket's own storage \
                         bucket '{name}'"
                    ));
                } else if live.contains(name.as_str()) {
                    errors.push(format!(
                        "{at}: encryption.previous_locations entry '{name}' is a bucket of \
                         this config. A live bucket in the list lets a writer with access to \
                         the backend copy its objects here. List only a bucket name that no \
                         bucket of this config uses"
                    ));
                }
                let storage = self
                    .bucket_storage(bucket)
                    .unwrap_or_else(|| (String::new(), bucket.to_ascii_lowercase()));
                listed_by
                    .entry(name)
                    .or_default()
                    .entry(storage)
                    .or_default()
                    .push(bucket);
            }
        }
        for (name, storages) in listed_by {
            if storages.len() > 1 {
                let buckets: Vec<&str> = storages.into_values().flatten().collect();
                errors.push(format!(
                    "buckets {buckets:?} all list '{name}' in encryption.previous_locations. \
                     One old bucket name can be restored into one bucket only"
                ));
            }
        }
        errors
    }

    /// Every old bucket name that a bucket lists, as `(listing bucket,
    /// backend of its storage, old name)`.
    pub fn previous_location_entries(&self) -> Vec<(String, String, String)> {
        let mut out = Vec::new();
        for (bucket, policy) in &self.buckets {
            let Some((backend, _)) = self.bucket_storage(bucket) else {
                continue;
            };
            for name in policy
                .encryption
                .iter()
                .flat_map(|e| e.previous_locations())
            {
                out.push((bucket.clone(), backend.clone(), name.clone()));
            }
        }
        out
    }

    /// A fatal error for each replication rule and lifecycle transition whose destination is a
    /// listed old name (or the real bucket behind a destination): the name takes no write.
    pub(super) fn reserved_destination_errors(&self) -> Vec<String> {
        let reserved = |bucket: &str| -> Option<String> {
            let real = self.bucket_storage(bucket).map(|(_, real)| real);
            [Some(bucket.to_ascii_lowercase()), real]
                .into_iter()
                .flatten()
                .find(|n| self.previous_location_holder(n).is_some())
        };
        let mut errors = Vec::new();
        let mut refuse = |what: String, destination: &str| {
            if let Some(name) = reserved(destination) {
                let holder = self.previous_location_holder(&name).unwrap_or_default();
                errors.push(format!(
                    "{what} writes into '{destination}', but the name '{name}' is listed in \
                     encryption.previous_locations of bucket '{holder}', so the proxy refuses \
                     every write to it. Point the destination at another bucket, or remove the \
                     entry from previous_locations"
                ));
            }
        };
        for rule in &self.replication.rules {
            refuse(
                format!("replication rule '{}'", rule.name),
                &rule.destination.bucket,
            );
        }
        for rule in &self.lifecycle.rules {
            if let crate::config_sections::LifecycleAction::Transition(t) = &rule.action {
                refuse(
                    format!("lifecycle rule '{}'", rule.name),
                    &t.destination.bucket,
                );
            }
        }
        errors
    }

    /// The bucket whose `previous_locations` lists `name`, if any. A listed
    /// name is never a client bucket (see `previous_location_errors`).
    pub fn previous_location_holder(&self, name: &str) -> Option<String> {
        let name = name.to_ascii_lowercase();
        self.previous_location_entries()
            .into_iter()
            .find(|(_, _, old)| *old == name)
            .map(|(holder, _, _)| holder)
    }

    /// The backends that hold a proxy key, from the backend itself or from any bucket stored on
    /// it. The proxy reserves a listed old name on each of them.
    fn keyed_backends(&self) -> std::collections::BTreeSet<String> {
        let has_key = |e: &BackendEncryptionConfig| e.primary_key().or(e.legacy_key()).is_some();
        let mut out: std::collections::BTreeSet<String> = self
            .backends
            .iter()
            .filter(|b| has_key(&b.encryption))
            .map(|b| b.name.to_string())
            .collect();
        for o in self.bucket_encryption_overrides() {
            if has_key(o.config) {
                out.insert(o.backend);
            }
        }
        out
    }

    /// A warning for each listed old name that exists as a bucket on a backend with a proxy key:
    /// `listed` = `(backend, bucket)` pairs of the live storage (`None` backend = the holder's).
    /// The bucket stays readable; the encrypting wrapper refuses its writes.
    pub fn previous_locations_in_use(&self, listed: &[(Option<String>, String)]) -> Vec<String> {
        let keyed = self.keyed_backends();
        let mut out = Vec::new();
        for (holder, holder_backend, old) in self.previous_location_entries() {
            let mut on: Vec<&str> = listed
                .iter()
                .filter(|(_, name)| *name == old)
                .map(|(b, _)| b.as_deref().unwrap_or(&holder_backend))
                .filter(|b| *b == holder_backend || keyed.contains(*b))
                .collect();
            on.sort_unstable();
            on.dedup();
            for backend in on {
                out.push(format!(
                    "bucket '{holder}': encryption.previous_locations entry '{old}' is a bucket \
                     that exists on backend '{backend}'. The proxy still reads its objects. It \
                     refuses every write to '{old}' while the entry stays. Remove the entry when \
                     the re-encrypt job has ended and the copy is verified"
                ));
            }
        }
        out
    }

    /// The fatal rule of `opaque_etag`: the stored ETag exists on an S3
    /// backend only (a filesystem backend has no ETag of the stored form).
    pub(super) fn opaque_etag_errors(&self) -> Vec<String> {
        let mut errors = Vec::new();
        for named in &self.backends {
            if named.encryption.opaque_etag()
                && matches!(named.backend, BackendConfig::Filesystem { .. })
            {
                errors.push(format!(
                    "backend '{}': encryption.opaque_etag needs an S3 backend: a filesystem \
                     backend has no stored ETag to show. Remove opaque_etag or use an S3 backend",
                    named.name
                ));
            }
        }
        for (bucket, policy) in &self.buckets {
            let Some(_) = policy.encryption.as_ref().filter(|e| e.opaque_etag()) else {
                continue;
            };
            let on_filesystem = self
                .bucket_storage(bucket)
                .and_then(|(backend, _)| self.backend_by_name(&backend))
                .is_some_and(|def| matches!(def, BackendConfig::Filesystem { .. }));
            if on_filesystem {
                errors.push(format!(
                    "bucket '{bucket}': encryption.opaque_etag needs an S3 backend: the bucket \
                     is stored on a filesystem backend, which has no stored ETag to show"
                ));
            }
        }
        errors
    }

    /// Two configured names on one `(backend, real bucket)` whose effective
    /// encryption differs: one deltaspace would be written in two forms.
    fn alias_encryption_disagreements(&self) -> Vec<String> {
        let mut by_storage: std::collections::BTreeMap<(String, String), Vec<&String>> =
            Default::default();
        for name in self.buckets.keys() {
            if let Some(storage) = self.bucket_storage(name) {
                by_storage.entry(storage).or_default().push(name);
            }
        }
        let mut errors = Vec::new();
        for ((backend, real), names) in by_storage {
            if names.len() < 2 {
                continue;
            }
            // Each name's own block (the resolver answers by storage, so
            // it would hide a name that carries no block or another one).
            let own = |n: &str| self.buckets.get(n).and_then(|p| p.encryption.clone());
            let first = own(names[0]);
            if names[1..].iter().any(|n| own(n) != first) {
                errors.push(format!(
                    "buckets {names:?} all store into bucket '{real}' on backend '{backend}' but \
                     do not agree on its encryption. The encryption belongs to the storage, so \
                     give every one of these names the same `encryption` block (or none)"
                ));
            }
        }
        errors
    }

    /// A key id that two sites give DIFFERENT key bytes, when one of them is
    /// a bucket override. (Two backends with that conflict are refused when
    /// the engine is built and warned about by `check`.)
    fn bucket_key_id_collisions(&self) -> Vec<String> {
        let keys = self.resolved_keys().keys;
        let mut errors = Vec::new();
        for (i, a) in keys.iter().enumerate() {
            for b in &keys[i + 1..] {
                let involves_bucket = matches!(a.site, EncryptionSite::Bucket(_))
                    || matches!(b.site, EncryptionSite::Bucket(_));
                if involves_bucket && a.key_id == b.key_id && a.key.0 != b.key.0 {
                    errors.push(format!(
                        "{} and {} use key id '{}' with DIFFERENT keys. A key id names one \
                         key everywhere (objects carry it to pick their key on read); give \
                         one of them another key id",
                        a.site.label(),
                        b.site.label(),
                        a.key_id
                    ));
                }
            }
        }
        errors.dedup();
        errors
    }

    /// Advisory warnings of the bucket overrides (part of `check`).
    pub(super) fn bucket_encryption_warnings(&self) -> Vec<String> {
        let mut warnings: Vec<String> = self
            .keyless_proxy_buckets()
            .into_iter()
            .map(|b| {
                format!(
                    "bucket '{b}' uses aes256-gcm-proxy but no key is configured: the proxy \
                     refuses every write to it (it never stores plaintext there). Set the \
                     bucket's encryption.key"
                )
            })
            .collect();
        // Owner decision 4: replication from an encrypted bucket into a
        // plaintext one is allowed, with a warning.
        let encrypts = |bucket: &str| {
            self.encryption_for_bucket(bucket)
                .is_some_and(|e| e.config.mode_tag() != "none")
        };
        let plaintext = |bucket: &str| {
            self.encryption_for_bucket(bucket)
                .is_some_and(|e| e.config.mode_tag() == "none")
        };
        for rule in &self.replication.rules {
            if encrypts(&rule.source.bucket) && plaintext(&rule.destination.bucket) {
                warnings.push(format!(
                    "replication rule '{}' copies the encrypted bucket '{}' into bucket '{}', \
                     which stores plaintext: the copies are not encrypted at rest. Give the \
                     destination an encryption (on the bucket or its backend) if that is not \
                     what you want",
                    rule.name, rule.source.bucket, rule.destination.bucket
                ));
            }
        }
        warnings
    }

    /// The modes that the own `encryption` block of a bucket stored on
    /// `backend` accepts (see `BUCKET_ENCRYPTION_MODES`).
    pub fn bucket_encryption_modes(&self, backend: &str) -> Vec<&'static str> {
        let on_filesystem = self
            .backend_by_name(backend)
            .is_some_and(|def| matches!(def, BackendConfig::Filesystem { .. }));
        BUCKET_ENCRYPTION_MODES
            .iter()
            .copied()
            .filter(|m| !(on_filesystem && NATIVE_MODES.contains(m)))
            .collect()
    }

    /// Bucket overrides in proxy mode with no key (the engine refuses every
    /// write to those buckets).
    pub fn keyless_proxy_buckets(&self) -> Vec<String> {
        self.buckets
            .iter()
            .filter(|(_, p)| {
                matches!(
                    p.encryption,
                    Some(BackendEncryptionConfig::Aes256GcmProxy { key: None, .. })
                )
            })
            .map(|(n, _)| n.clone())
            .collect()
    }

    /// The key ids that `bucket` can still decrypt with when `backend` serves it:
    /// its own block's slots, and the SITE keys of that backend. NOT the keys of
    /// other buckets on that backend: a bucket must never depend on another
    /// bucket's block to read its own objects (review A: two buckets that shared
    /// a key id could drop it one after the other, each step looking safe because
    /// the other still held it).
    pub(crate) fn key_ids_readable_on(
        &self,
        bucket: &str,
        backend: Option<&str>,
    ) -> Vec<(String, String)> {
        let mut held = Vec::new();
        if let Some(enc) = self.buckets.get(bucket).and_then(|p| p.encryption.as_ref()) {
            held.extend(resolve_site_keys(KeyScope::Bucket(bucket), enc).held());
        }
        if let Some(backend) = backend {
            if let Some(enc) = self.encryption_at(&EncryptionSite::Backend(backend.to_string())) {
                held.extend(resolve_site_keys(KeyScope::Backend(backend), enc).held());
            }
        }
        held.into_iter().map(|(id, print, _)| (id, print)).collect()
    }

    /// The apply gate of every key a bucket override held in `old`
    /// (review A). For each bucket, a key id of its own block (primary or
    /// legacy) must stay readable BY THAT BUCKET in `self`: in its own
    /// block, or in the slots of the backend it is stored on.
    ///
    /// * An ACTIVE key never leaves in one step: keep it as the bucket's
    ///   `legacy_key` (the admin API does that when the body leaves
    ///   `legacy_key` out). A migrate flip keeps the bucket's block, so it
    ///   passes.
    /// * A LEGACY key leaves only when the request confirms its id
    ///   (`confirmed`, from the `X-DGP-Confirm-Key-Removal` header or
    ///   `config apply --confirm-key-removal`), after the operator checked
    ///   `GET /backends/<backend>/legacy-key-usage?bucket=<bucket>`, which
    ///   scans every bucket stored on that backend.
    ///
    /// Migrate's transient routes (`__dgmigrate_*`) are internal and skipped.
    ///
    /// `absent` names configured buckets that do not exist on their storage
    /// (the caller lists the storage). Such a bucket holds no object, so
    /// its keys leave with no gate: the rollback of a create that failed,
    /// and the removal of settings for a bucket that was never created.
    pub fn dropped_bucket_keys(
        &self,
        old: &Config,
        confirmed: &[String],
        absent: &[String],
    ) -> Vec<String> {
        let mut errors = Vec::new();
        for (name, policy) in &old.buckets {
            let Some(enc) = policy.encryption.as_ref() else {
                continue;
            };
            if name.starts_with(crate::maintenance::migrate::TRANSIENT_PREFIX) {
                continue;
            }
            if absent.iter().any(|a| a == name) {
                continue;
            }
            let keys = resolve_site_keys(KeyScope::Bucket(name), enc);
            let serving = self.serving_backend_after(old, name);
            let readable = self.key_ids_readable_on(name, serving.as_deref());
            // Fixed before, unfixed now: the bucket's block is gone and the router picks its backend.
            let unpinned =
                old.bucket_storage(name).is_some() && self.bucket_storage(name).is_none();
            let owner = format!("bucket '{name}'");
            for lost in lost_keys(&keys, &readable) {
                errors.extend(if unpinned && !lost.key_changed {
                    unserved_key_error(&owner, &lost.id, serving.as_deref(), confirmed)
                } else {
                    lost_key_error(&owner, &lost, confirmed)
                });
            }
        }
        errors
    }

    /// The apply gate of a backend's keys, like the bucket one: each id the
    /// backend held (primary and legacy) that the new config neither keeps as
    /// its primary nor as its legacy key leaves only when the request confirms its id
    /// (`X-DGP-Confirm-Key-Removal`, `config apply --confirm-key-removal`),
    /// after the operator checked `GET /backends/<backend>/legacy-key-usage`.
    /// A backend that leaves the config takes its keys with it and is not
    /// judged here.
    pub fn dropped_backend_keys(&self, old: &Config, confirmed: &[String]) -> Vec<String> {
        let mut errors = Vec::new();
        for backend in &old.backends {
            let Some(site) = self.encryption_at(&EncryptionSite::Backend(backend.name.to_string()))
            else {
                continue;
            };
            let before = resolve_site_keys(KeyScope::Backend(&backend.name), &backend.encryption);
            let after = resolve_site_keys(KeyScope::Backend(&backend.name), site);
            let readable: Vec<(String, String)> = after
                .held()
                .into_iter()
                .map(|(id, print, _)| (id, print))
                .collect();
            for lost in lost_keys(&before, &readable) {
                errors.extend(lost_key_error(
                    &format!("backend '{}'", backend.name),
                    &lost,
                    confirmed,
                ));
            }
        }
        errors
    }

    /// For the apply response: one note per configured bucket whose
    /// effective write encryption (mode and key id) changes from `old`.
    /// Existing objects keep the form they were written in; the
    /// re-encrypt job rewrites them. Migrate's transient routes are skipped,
    /// and so are the buckets in `converting` (the apply started their
    /// conversion and queued the job itself).
    /// `moved`: the buckets that a storage row covers; their old objects are not called readable.
    pub fn bucket_encryption_notes(
        &self,
        old: &Config,
        converting: &[&str],
        moved: &[String],
    ) -> Vec<String> {
        let names: std::collections::BTreeSet<&String> =
            self.buckets.keys().chain(old.buckets.keys()).collect();
        let mut notes = Vec::new();
        for name in names {
            if name.starts_with(crate::maintenance::migrate::TRANSIENT_PREFIX)
                || converting.iter().any(|c| c.eq_ignore_ascii_case(name))
            {
                continue;
            }
            let (Some(before), Some(after)) = (
                old.encryption_for_bucket(name),
                self.encryption_for_bucket(name),
            ) else {
                continue;
            };
            let id = |e: &BucketEncryption<'_>| {
                let kid = e.site_keys().primary_id().map(str::to_string);
                (e.config.mode_tag(), kid)
            };
            let (b, a) = (id(&before), id(&after));
            if b == a {
                continue;
            }
            let describe = |(mode, kid): &(&str, Option<String>)| match kid {
                Some(kid) => format!("{mode} (key id '{kid}')"),
                None => mode.to_string(),
            };
            if moved.iter().any(|m| m.eq_ignore_ascii_case(name)) {
                notes.push(format!(
                    "bucket '{name}': new writes use {} instead of {}. A storage row covers \
                     this bucket: objects stored before may not be readable after this change",
                    describe(&a),
                    describe(&b)
                ));
                continue;
            }
            notes.push(format!(
                "bucket '{name}': new writes use {} instead of {}. Objects stored before keep \
                 their old form and stay readable. To rewrite them, start a re-encrypt \
                 job on the bucket",
                describe(&a),
                describe(&b)
            ));
        }
        notes
    }
}

/// A key id of the old config that the new one does not keep readable.
struct LostKey {
    id: String,
    primary: bool,
    /// The id stays, but it names another key: old objects would decrypt wrongly.
    key_changed: bool,
}

/// THE judge of both key gates: every key that `before` holds (primary and
/// legacy) must be held again in `readable` (id, fingerprint). A read finds its
/// key by fingerprint, so a new id for the same key loses nothing; an old id
/// that now names another key is lost.
fn lost_keys(before: &SiteKeys, readable: &[(String, String)]) -> Vec<LostKey> {
    before
        .held()
        .into_iter()
        .filter_map(|(id, print, primary)| {
            let key_changed = readable.iter().any(|(i, p)| *i == id && *p != print);
            let held = readable.iter().any(|(_, p)| *p == print);
            (key_changed || !held).then_some(LostKey {
                key_changed,
                id,
                primary,
            })
        })
        .collect()
}

/// The refusal for one lost id, or `None` when the request confirmed it.
/// An active key and a key that changed under its id are never confirmable: the
/// usage scan counts only the legacy id, so an active key leaves in two steps.
fn lost_key_error(owner: &str, lost: &LostKey, confirmed: &[String]) -> Option<String> {
    let id = &lost.id;
    if lost.key_changed {
        return Some(format!(
            "{owner}: key id '{id}' now names a different key. Objects written under the old \
             key would be decrypted with the new one and fail. Give the new key its own id"
        ));
    }
    if lost.primary {
        return Some(format!(
            "{owner}: this change removes key id '{id}', which it writes with. Objects written \
             under it would become unreadable. Set the new key (or mode none) and leave the \
             legacy key out: the old key then moves to the legacy key. Then run a re-encrypt \
             job. When no object uses the legacy key any more, remove it with Clear Legacy Key"
        ));
    }
    if confirmed.iter().any(|c| c == id) {
        return None;
    }
    Some(format!(
        "{owner}: this change removes the legacy (decrypt-only) key id '{id}'. Objects that \
         still carry it would become unreadable. Use Clear Legacy Key on the Backends page: it \
         checks every bucket on the backend first. To confirm the removal in this change, send \
         the header `X-DGP-Confirm-Key-Removal: {id}` (`config apply --confirm-key-removal {id}`)"
    ))
}

/// The refusal for a key id that the backend now serving an unpinned bucket does not
/// hold (`None` = no backend at its old place serves it), or `None` when confirmed.
fn unserved_key_error(
    owner: &str,
    id: &str,
    serving: Option<&str>,
    confirmed: &[String],
) -> Option<String> {
    if confirmed.iter().any(|c| c == id) {
        return None;
    }
    let served = match serving {
        Some(backend) => format!(
            "after this change the bucket has no backend of its own, so its objects are served \
             from backend '{backend}', which does not hold key id '{id}'"
        ),
        None => format!(
            "after this change the bucket has no backend of its own, and no backend at the same \
             place serves its objects, so no backend holds key id '{id}' for them"
        ),
    };
    Some(format!(
        "{owner}: {served}. Objects written under it would become unreadable. Set `backend:` on \
         the bucket, or add the key to the backend that serves it. To remove the key anyway, \
         send the header `X-DGP-Confirm-Key-Removal: {id}` (`config apply \
         --confirm-key-removal {id}`, with `--confirm-storage-change` when the answer lists \
         storage changes)"
    ))
}

/// Does a proxy-AES config name its primary key id?
fn enc_has_key_id(enc: &BackendEncryptionConfig) -> bool {
    matches!(
        enc,
        BackendEncryptionConfig::Aes256GcmProxy {
            key_id: Some(_),
            ..
        }
    )
}
