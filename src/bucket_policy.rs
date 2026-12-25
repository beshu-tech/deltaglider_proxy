// SPDX-License-Identifier: BUSL-1.1

//! Per-bucket policy configuration and public prefix access control.
//!
//! Each bucket can override global compression settings, route to a
//! specific named backend, and expose key prefixes for unauthenticated
//! read-only access.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// Per-bucket policy overrides. All fields are optional — `None` means
/// "use the global default".
///
/// `deny_unknown_fields`: a field this binary does not know is a load
/// error that names the field, never silently dropped. A later release
/// that adds a bucket field (per-bucket encryption, issue #116) then fails
/// closed on a downgrade or a mixed rolling deploy instead of running
/// without it.
#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BucketPolicyConfig {
    /// Enable/disable delta compression for this bucket.
    /// When `false`, all files in this bucket are stored as passthrough
    /// regardless of file type or size.
    // Omitted when unset, like every other override: persisting and
    // exporting used to write `compression: null` / `max_delta_ratio: null`
    // into every bucket of the operator's YAML.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compression: Option<bool>,

    /// Change which file types this bucket tries to store as deltas: the
    /// built-in list (`DEFAULT_DELTA_EXTENSIONS`) plus `add`, minus `remove`.
    /// Entries are extensions without the dot (`bin`, `tar.zst`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delta_extensions: Option<DeltaExtensions>,

    /// Override the global `max_delta_ratio` for this bucket.
    /// Delta is kept only if `delta_size / original_size < ratio`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_delta_ratio: Option<f32>,

    /// Route this bucket to a specific named backend.
    /// When `None`, uses the default backend.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backend: Option<String>,

    /// Map this virtual bucket name to a different real bucket on the backend.
    /// Example: virtual "archive" → real "prod-archive-2024" on backend "hetzner".
    /// When `None`, the virtual bucket name equals the real bucket name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alias: Option<String>,

    /// Key prefixes allowing unauthenticated read-only access (GET, HEAD, LIST).
    /// Example: `["builds/", "releases/v2/"]` allows anonymous download of all
    /// objects under those prefixes. Empty vec (default) = no public access.
    /// Use trailing `/` to ensure directory-aligned matching.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub public_prefixes: Vec<String>,

    /// Shorthand: `public: true` makes the **entire bucket** readable
    /// anonymously (equivalent to `public_prefixes: [""]`). Expanded at
    /// load time by [`Self::normalize`]; the canonical exporter prefers
    /// this shorthand when the expansion is unambiguous so GitOps diffs
    /// stay compact.
    ///
    /// Only one of `public` and `public_prefixes` may be set to a
    /// non-default value; mixing them is rejected as operator error
    /// (two sources of truth for the same semantics). `public: false`
    /// is accepted as an explicit "not public" marker and is a no-op
    /// on an empty `public_prefixes`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub public: Option<bool>,

    /// Maximum storage size in bytes for this bucket. When set, PUT requests
    /// that would exceed this limit are rejected with 403. Uses cached usage
    /// data (soft quota — may overshoot by up to 5 minutes of writes).
    /// Example: `10737418240` = 10 GB. `0` = freeze bucket (block all writes).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quota_bytes: Option<u64>,

    /// Declare this bucket a replication destination only: all CLIENT writes
    /// (PUT, DELETE, multipart, copy-into, admin bulk ops) are refused with
    /// 403 so replication remains the single writer. This makes a non-CAS
    /// backend (e.g. Backblaze B2) safe to use as a mirror under
    /// multi-instance — see docs/product/how-to/backend-capability-validation.md.
    /// Reads are unaffected.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub replication_target_only: bool,

    /// Per-bucket encryption at rest (issue #116): the same schema as a
    /// backend's `encryption`. When set, it replaces the backend's
    /// encryption for this bucket's writes. It belongs to the REAL bucket
    /// (backend + real name), so every virtual name of that storage must
    /// agree. Rules (`Config::check_fatal`): proxy AES only (native SSE
    /// per bucket is not supported yet), an explicit `key_id` (and an
    /// explicit `legacy_key_id` with a `legacy_key`), an explicit
    /// `backend:` when named backends exist, and no `config_sync_bucket`.
    /// `None` = the bucket inherits the backend's encryption.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub encryption: Option<crate::config::BackendEncryptionConfig>,
}

/// A bucket's change to the delta-eligible file types. See
/// [`BucketPolicyConfig::delta_extensions`].
#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DeltaExtensions {
    /// Extensions to try as deltas on top of the built-in list.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub add: Vec<String>,
    /// Built-in extensions this bucket stores as they are.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub remove: Vec<String>,
}

impl DeltaExtensions {
    /// Normalize both lists ([`crate::deltaglider::normalize_extension`]),
    /// sorted and without duplicates. An entry in both lists is an error.
    fn normalize(&mut self) -> Result<(), String> {
        let norm = |list: &[String]| -> Result<Vec<String>, String> {
            let mut out = list
                .iter()
                .map(|e| crate::deltaglider::normalize_extension(e))
                .collect::<Result<Vec<_>, _>>()?;
            out.sort();
            out.dedup();
            Ok(out)
        };
        self.add = norm(&self.add).map_err(|e| format!("delta_extensions.add: {e}"))?;
        self.remove = norm(&self.remove).map_err(|e| format!("delta_extensions.remove: {e}"))?;
        if let Some(both) = self.add.iter().find(|e| self.remove.contains(e)) {
            return Err(format!(
                "delta_extensions: `{both}` is in both `add` and `remove`; keep it in one list"
            ));
        }
        Ok(())
    }

    fn is_empty(&self) -> bool {
        self.add.is_empty() && self.remove.is_empty()
    }
}

/// Why a `public_prefix` was rejected during validation. Carries enough
/// context for the caller to emit a precise operator-facing log line.
/// The `BucketPolicyRegistry::new` path logs each variant; the snapshot
/// path discards silently — but both share the SAME decision so the two
/// surfaces (IAM authz vs anonymous admission) can never drift.
enum PrefixOutcome {
    /// Accepted; carries the normalized (leading-`/`-stripped) prefix.
    /// `is_empty()` on the inner string means whole-bucket-public.
    Accept(String),
    /// `"/"`, `"//"`, … — strips to empty and would silently become
    /// "entire bucket public". Almost certainly a typo.
    BareSlash,
    /// Contains `..`, NUL, or `//` after stripping the leading slash.
    Dangerous,
    /// Non-empty prefix without a trailing `/` — would match siblings
    /// like `builds-internal/`. Carries the stripped prefix for the
    /// error message.
    MissingTrailingSlash(String),
}

/// Single source of truth for public-prefix validation + normalization.
///
/// Both [`BucketPolicyRegistry::new`] (IAM authz surface) and
/// [`PublicPrefixSnapshot::from_config`] (anonymous-admission surface)
/// route every prefix through here so the two can never drift on what
/// counts as a valid, directory-shaped public prefix. The directory-shape
/// rule itself is delegated to [`crate::security::validate_public_prefix`].
///
/// Pure: no logging, no I/O. Callers map the [`PrefixOutcome`] to their
/// own logging / accept-or-discard policy.
fn validate_and_normalize_prefix(prefix: &str) -> PrefixOutcome {
    // Reject bare-slash variants explicitly. `"/"`, `"//"`, `"///"` etc.
    // would strip to empty string and silently become "entire bucket
    // public" — almost certainly a typo rather than intent.
    if !prefix.is_empty() && prefix.chars().all(|c| c == '/') {
        return PrefixOutcome::BareSlash;
    }
    // Strip ALL leading slashes — stripping only one leaves `"//a/"` as `"/a/"`,
    // which is accepted but then re-normalizes to `"a/"` (non-idempotent). An
    // internal `//` still trips the dangerous-pattern gate below.
    let p = prefix.trim_start_matches('/').to_string();
    // Directory-shape + dangerous-pattern gate (shared validator). It
    // accepts the empty string (whole-bucket-public), rejects `..`/NUL/`//`,
    // and requires a trailing `/` on non-empty prefixes.
    match crate::security::validate_public_prefix(&p) {
        Ok(()) => PrefixOutcome::Accept(p),
        Err(_) if p.contains("..") || p.contains('\0') || p.contains("//") => {
            PrefixOutcome::Dangerous
        }
        Err(_) => PrefixOutcome::MissingTrailingSlash(p),
    }
}

impl BucketPolicyConfig {
    /// Expand shorthand forms into their canonical representation. Call
    /// this exactly once, after deserialization and before the config is
    /// handed off to the engine / snapshot builders.
    ///
    /// Currently normalises:
    /// - `public: true` with empty `public_prefixes` → `public_prefixes:
    ///   [""]` (the "entire bucket is public" convention consumed by
    ///   [`PublicPrefixSnapshot::is_public_read`]).
    /// - `public: false` → no-op; kept as-is so the operator's intent
    ///   survives a round-trip.
    ///
    /// Returns an error when both `public: true` and a non-empty
    /// `public_prefixes` are set: picking one silently would lose the
    /// other's semantics. The operator must collapse them manually.
    pub fn normalize(&mut self) -> Result<(), String> {
        // Idempotency contract: calling `normalize()` twice must
        // succeed. Admin paths now call this on PATCH, and defensive
        // re-validation before persist would double up. If
        // `public_prefixes` is already exactly the `[""]` sentinel AND
        // `public: true` is set, that's the post-first-expansion state
        // — re-accept it as-is rather than treating the sentinel as a
        // conflict.
        if let Some(exts) = self.delta_extensions.as_mut() {
            exts.normalize()?;
            if exts.is_empty() {
                self.delta_extensions = None;
            }
        }
        let already_expanded = self.public == Some(true)
            && self.public_prefixes.len() == 1
            && self.public_prefixes[0].is_empty();

        match self.public {
            Some(true) => {
                if !already_expanded && !self.public_prefixes.is_empty() {
                    return Err(format!(
                        "`public: true` and `public_prefixes: {:?}` cannot both be set on the same bucket — \
                         they are two syntaxes for the same concept. Use one: `public: true` for \
                         the entire bucket, or `public_prefixes: [...]` for specific key prefixes.",
                        self.public_prefixes
                    ));
                }
                // `public_prefixes: [""]` is the existing "entire bucket is
                // public" convention (see `is_public_read` where the empty
                // prefix matches everything). The shorthand expands to the
                // same runtime data, so no evaluator change is needed.
                if !already_expanded {
                    self.public_prefixes = vec![String::new()];
                }
                // Leave `public = Some(true)` set: the canonical exporter
                // uses it to emit the compact shorthand form again.
            }
            Some(false) | None => {
                // Either explicit "not public" or absence of opinion.
                // Nothing to expand — `public_prefixes` is the source of
                // truth. We null out explicit-false to match the default
                // (absence), which keeps round-tripped YAML minimal.
                if self.public == Some(false) {
                    self.public = None;
                }
            }
        }
        Ok(())
    }

    /// Inverse of [`Self::normalize`]: collapse the canonical form back
    /// into the `public: true` shorthand when it's unambiguous. Called
    /// by the canonical YAML exporter so GitOps diffs prefer the compact
    /// shorthand representation.
    ///
    /// Returns the policy with `public = Some(true)` and an empty
    /// `public_prefixes` when the expansion is unambiguous (exactly one
    /// prefix, equal to `""`). Otherwise returns the policy unchanged.
    pub fn collapse_to_shorthand(&self) -> Self {
        let mut out = self.clone();
        if out.public_prefixes.len() == 1 && out.public_prefixes[0].is_empty() {
            out.public = Some(true);
            out.public_prefixes.clear();
        }
        out
    }
}

/// Resolved bucket policies with global defaults applied.
/// Constructed from `Config` at engine startup.
pub struct BucketPolicyRegistry {
    policies: HashMap<String, BucketPolicyConfig>,
    /// The built-in delta-eligible file types, and one router per bucket
    /// that changes them (`delta_extensions`).
    default_router: crate::deltaglider::FileRouter,
    bucket_routers: HashMap<String, crate::deltaglider::FileRouter>,
    default_compression: bool,
    default_max_delta_ratio: f32,
    /// Lowercased REAL storage names of every `replication_target_only` bucket
    /// (`alias` or, absent one, the virtual name). A client write to an
    /// UNCONFIGURED name equal to one of these resolves — via the cross-backend
    /// probe in `resolve_existing_named` — onto the protected mirror's storage,
    /// so it must be blocked even though no policy is keyed under that name.
    replication_target_real_names: std::collections::HashSet<String>,
    /// Lowercased coordination buckets: reserved for the proxy's own sync
    /// client (synced IAM DB, leases, locks). See [`Self::reserved_bucket_reason`].
    /// More than one only while a changed `config_sync_bucket` waits for a
    /// restart: the running sync client still writes to the old one.
    reserved_buckets: std::collections::BTreeSet<String>,
}

/// A bucket name admitted by [`BucketPolicyRegistry::client_bucket`]: not
/// the coordination bucket. Only that function makes one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClientBucket(String);

impl ClientBucket {
    pub fn as_str(&self) -> &str {
        &self.0
    }
    pub fn into_string(self) -> String {
        self.0
    }
}

impl std::ops::Deref for ClientBucket {
    type Target = str;
    fn deref(&self) -> &str {
        &self.0
    }
}

impl AsRef<str> for ClientBucket {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Display for ClientBucket {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl serde::Serialize for ClientBucket {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&self.0)
    }
}

impl BucketPolicyRegistry {
    /// Reserve a coordination bucket (`config_sync_bucket`). Builder; adds
    /// to the buckets already reserved. `None` or empty reserves nothing.
    pub fn with_reserved_bucket(mut self, bucket: Option<&str>) -> Self {
        self.reserve_bucket(bucket);
        self
    }

    /// [`Self::with_reserved_bucket`] in place.
    pub fn reserve_bucket(&mut self, bucket: Option<&str>) {
        if let Some(b) = bucket.map(str::trim).filter(|b| !b.is_empty()) {
            self.reserved_buckets.insert(b.to_ascii_lowercase());
        }
    }

    /// The reserved coordination buckets, lowercased.
    pub fn reserved_buckets(&self) -> impl Iterator<Item = &str> {
        self.reserved_buckets.iter().map(String::as_str)
    }

    /// Whether `bucket` is a reserved coordination bucket.
    pub fn is_reserved(&self, bucket: &str) -> bool {
        self.reserved_buckets.contains(&bucket.to_ascii_lowercase())
    }

    /// THE admission of a bucket name that a client or admin request (or an
    /// admin-born job) will read or write: refused when it is the
    /// coordination bucket. A [`ClientBucket`] exists only past this check,
    /// so a code path that needs one cannot skip it (review B3).
    pub fn client_bucket(&self, bucket: &str) -> Result<ClientBucket, String> {
        match self.reserved_bucket_reason(bucket) {
            Some(reason) => Err(reason),
            None => Ok(ClientBucket(bucket.to_string())),
        }
    }

    /// Why a client request to `bucket` is refused, for every identity
    /// (admins included): an object written there could replace the synced
    /// IAM database or a lease on every peer. `None` = not reserved.
    pub fn reserved_bucket_reason(&self, bucket: &str) -> Option<String> {
        self.is_reserved(bucket).then(|| {
            format!(
                "Bucket '{bucket}' is the coordination bucket (config_sync_bucket): it is \
                 reserved for the proxy's own config sync, leases and locks, and no client \
                 may read or write it"
            )
        })
    }

    /// Create a registry from per-bucket configs and global defaults.
    ///
    /// Accepts any `IntoIterator` over `(bucket_name, policy)` so both
    /// `HashMap` and the canonical `BTreeMap` on `Config::buckets` flow
    /// through without a separate conversion call site. The registry's
    /// internal storage is `HashMap` — lookups are hot, ordering is not.
    pub fn new(
        policies: impl IntoIterator<Item = (String, BucketPolicyConfig)>,
        default_max_delta_ratio: f32,
    ) -> Self {
        let policies: HashMap<String, BucketPolicyConfig> = policies.into_iter().collect();
        // Normalize bucket names to lowercase and validate ratio values + public prefixes
        let policies: HashMap<String, BucketPolicyConfig> = policies
            .into_iter()
            .map(|(k, mut v)| {
                if let Some(ratio) = v.max_delta_ratio {
                    if !(0.0..=1.0).contains(&ratio) {
                        tracing::warn!(
                            "Bucket '{}' has invalid max_delta_ratio {:.2} (must be 0.0-1.0), ignoring override",
                            k, ratio
                        );
                        v.max_delta_ratio = None;
                    }
                }
                // Validate and normalize public prefixes
                if !v.public_prefixes.is_empty() {
                    let original_count = v.public_prefixes.len();
                    v.public_prefixes = v
                        .public_prefixes
                        .into_iter()
                        .filter_map(|p| {
                            // `original` is the as-authored form so warnings
                            // point at what the operator actually wrote, not
                            // the stripped form. Validation + normalization
                            // is delegated to the shared
                            // `validate_and_normalize_prefix` so this path
                            // can't drift from the snapshot builder.
                            let original = &p;
                            match validate_and_normalize_prefix(&p) {
                                PrefixOutcome::BareSlash => {
                                    tracing::warn!(
                                        "Bucket '{}': rejecting public_prefix {:?} — bare slashes are ambiguous. \
                                         Use `public: true` (or an explicit empty string) for whole-bucket exposure.",
                                        k, original
                                    );
                                    None
                                }
                                PrefixOutcome::Dangerous => {
                                    tracing::warn!(
                                        "Bucket '{}': rejecting invalid public_prefix {:?} (contains .., null, or //)",
                                        k, original
                                    );
                                    None
                                }
                                PrefixOutcome::MissingTrailingSlash(stripped) => {
                                    tracing::error!(
                                        "Bucket '{}': REJECTING public_prefix {:?} — missing trailing '/'. \
                                         Without the slash this would match '{}anything'. \
                                         Use {:?} if you meant a directory.",
                                        k,
                                        original,
                                        stripped,
                                        format!("{stripped}/")
                                    );
                                    None
                                }
                                PrefixOutcome::Accept(normalized) => {
                                    // Warn about entire-bucket exposure (only
                                    // hits when the operator literally wrote
                                    // the empty string — bare-slash variants
                                    // are rejected above).
                                    if normalized.is_empty() {
                                        tracing::warn!(
                                            "Bucket '{}': public_prefix is empty string — the ENTIRE bucket is publicly readable!",
                                            k
                                        );
                                    }
                                    Some(normalized)
                                }
                            }
                        })
                        .collect();
                    v.public_prefixes.sort();
                    v.public_prefixes.dedup();
                    let valid_count = v.public_prefixes.len();
                    if valid_count > 0 {
                        tracing::info!(
                            "Bucket '{}' has {} public prefix(es): {:?}",
                            k,
                            valid_count,
                            v.public_prefixes
                        );
                    }
                    if valid_count < original_count {
                        tracing::warn!(
                            "Bucket '{}': {} public prefix(es) rejected during validation",
                            k,
                            original_count - valid_count
                        );
                    }
                }
                (k.to_ascii_lowercase(), v)
            })
            .collect();
        // Index the real storage name of every marked bucket (alias, else the
        // virtual name) so an unconfigured request onto that storage is blocked.
        let replication_target_real_names: std::collections::HashSet<String> = policies
            .iter()
            .filter(|(_, p)| p.replication_target_only)
            .map(|(name, p)| {
                p.alias
                    .clone()
                    .unwrap_or_else(|| name.clone())
                    .to_ascii_lowercase()
            })
            .collect();
        let bucket_routers = policies
            .iter()
            .filter_map(|(name, p)| {
                let exts = p.delta_extensions.as_ref()?;
                // `normalize` ran at load; a registry built from an
                // unnormalized policy (tests) normalizes here, and an
                // invalid entry falls back to the built-in list.
                let mut exts = exts.clone();
                if let Err(e) = exts.normalize() {
                    tracing::warn!("Bucket '{name}': {e}; using the built-in file types");
                    return None;
                }
                Some((
                    name.clone(),
                    crate::deltaglider::FileRouter::with_overrides(&exts.add, &exts.remove),
                ))
            })
            .collect();
        Self {
            reserved_buckets: Default::default(),
            default_router: crate::deltaglider::FileRouter::new(),
            bucket_routers,
            policies,
            default_compression: true,
            default_max_delta_ratio,
            replication_target_real_names,
        }
    }

    /// Whether `key`'s file type is one that `bucket` tries to store as a
    /// delta (the built-in list, changed by the bucket's `delta_extensions`).
    /// Says nothing about `compression: false`; see [`Self::compression_enabled`].
    pub fn is_delta_eligible(&self, bucket: &str, key: &str) -> bool {
        self.bucket_routers
            .get(bucket)
            .unwrap_or(&self.default_router)
            .is_delta_eligible(key)
    }

    /// Whether delta compression is enabled for this bucket.
    pub fn compression_enabled(&self, bucket: &str) -> bool {
        self.policies
            .get(bucket)
            .and_then(|p| p.compression)
            .unwrap_or(self.default_compression)
    }

    /// The max delta ratio for this bucket (per-bucket override or global).
    /// When a bucket has compression explicitly enabled but no threshold set,
    /// and the global ratio is 0 (compression disabled globally), use 0.75
    /// as a sensible default — otherwise the per-bucket compression flag
    /// would have no effect.
    pub fn max_delta_ratio(&self, bucket: &str) -> f32 {
        if let Some(policy) = self.policies.get(bucket) {
            if let Some(ratio) = policy.max_delta_ratio {
                return ratio;
            }
            // Per-bucket compression explicitly ON, but no threshold set
            // and global is 0 (disabled) → use sensible default
            if policy.compression == Some(true) && self.default_max_delta_ratio == 0.0 {
                return 0.75;
            }
        }
        self.default_max_delta_ratio
    }

    /// Get the quota for a bucket (None = unlimited).
    pub fn quota_bytes(&self, bucket: &str) -> Option<u64> {
        self.policies.get(bucket).and_then(|p| p.quota_bytes)
    }

    /// Whether client writes to this bucket are disabled because it is a
    /// declared replication destination (single-writer guarantee).
    pub fn replication_target_only(&self, bucket: &str) -> bool {
        self.policies
            .get(bucket)
            .is_some_and(|p| p.replication_target_only)
    }

    /// Reason (if any) a client write to `bucket` must be blocked to preserve
    /// the `replication_target_only` single-writer guarantee. `None` = allowed.
    ///
    /// Two cases: the CONFIGURED marked name (looked up directly), and an
    /// UNCONFIGURED name that equals a marked bucket's real storage name — the
    /// alias hole, where `resolve_existing_named`'s cross-backend probe would
    /// otherwise route the write onto protected storage. Over-blocking a
    /// genuinely-different same-named bucket is the safe trade (a 403 with a
    /// fix hint vs. silent mirror corruption); an explicit backend route
    /// disambiguates it, since configured names bypass the probe.
    pub fn client_write_block_reason(&self, bucket: &str) -> Option<String> {
        let key = bucket.to_ascii_lowercase();
        if self.replication_target_only(&key) {
            return Some(format!(
                "Bucket '{bucket}' is configured for replication targets only: client writes are \
                 disabled so replication remains the single writer — see {url}",
                url = crate::coordination::capability::CAPABILITY_DOC_URL
            ));
        }
        // Only UNCONFIGURED names are dangerous here: a configured name resolves
        // via its own route (or the default-backend head-probe) to its OWN
        // storage and never falls through to the cross-backend probe that would
        // reach the mirror. So a name with its own policy is exempt — which is
        // exactly the "declare it explicitly with a backend route" escape hatch
        // the message promises.
        if !self.policies.contains_key(&key) && self.replication_target_real_names.contains(&key) {
            return Some(format!(
                "Bucket name '{bucket}' maps to the storage of a bucket configured for \
                 replication targets only, so client writes are blocked to keep replication the \
                 single writer. If this is a different bucket, declare it explicitly with a \
                 backend route — see {url}",
                url = crate::coordination::capability::CAPABILITY_DOC_URL
            ));
        }
        None
    }

    /// Resolve routing for a bucket: returns (backend_name, real_bucket_name).
    /// `None` backend means use the default backend.
    pub fn resolve_backend<'a>(&'a self, bucket: &'a str) -> (Option<&'a str>, &'a str) {
        match self.policies.get(bucket) {
            Some(policy) => {
                let backend = policy.backend.as_deref();
                let real_bucket = policy.alias.as_deref().unwrap_or(bucket);
                (backend, real_bucket)
            }
            None => (None, bucket),
        }
    }

    /// All configured bucket policies (for admin API).
    pub fn policies(&self) -> &HashMap<String, BucketPolicyConfig> {
        &self.policies
    }

    /// Build a routing table from bucket policies (for RoutingBackend).
    /// Returns map of virtual_bucket → (backend_name, real_bucket_name_or_none).
    pub fn routing_table(&self) -> HashMap<String, (String, Option<String>)> {
        routing_table_of(&self.policies)
    }
}

/// THE routing table of a policy set: every policy with a `backend:` (name in lowercase).
/// The engine's router and the config's serving-backend rule both build it here.
pub(crate) fn routing_table_of<'a, I>(policies: I) -> HashMap<String, (String, Option<String>)>
where
    I: IntoIterator<Item = (&'a String, &'a BucketPolicyConfig)>,
{
    policies
        .into_iter()
        .filter_map(|(bucket, policy)| {
            policy.backend.as_ref().map(|backend_name| {
                (
                    bucket.to_ascii_lowercase(),
                    (backend_name.clone(), policy.alias.clone()),
                )
            })
        })
        .collect()
}

/// Check if a key falls under a prefix.
/// Empty prefix matches everything (entire bucket public).
/// Otherwise, key must start with prefix.
fn key_matches_prefix(key: &str, prefix: &str) -> bool {
    prefix.is_empty() || key.starts_with(prefix)
}

// ── Public Prefix Snapshot (lock-free, hot-swappable) ──

/// Pre-built snapshot of public prefix config for the SigV4 auth middleware.
/// Stored in `Arc<ArcSwap<PublicPrefixSnapshot>>` and swapped atomically
/// on config hot-reload. Reading is lock-free (no mutex on the hot path).
#[derive(Clone, Debug, Default)]
pub struct PublicPrefixSnapshot {
    /// bucket_name (lowercase) → sorted vec of public prefixes
    entries: HashMap<String, Vec<String>>,
}

impl PublicPrefixSnapshot {
    /// Build from bucket policy config (called at startup and on hot-reload).
    /// Applies the same validation as `BucketPolicyRegistry::new()` — rejects
    /// dangerous prefixes (`..`, null bytes, `//`) and strips leading `/`.
    ///
    /// Accepts any iterator-backed map so both `HashMap` and the canonical
    /// `BTreeMap` on `Config::buckets` work without a conversion dance at
    /// the call site.
    pub fn from_config<'a, I>(buckets: I) -> Self
    where
        I: IntoIterator<Item = (&'a String, &'a BucketPolicyConfig)>,
    {
        let entries = buckets
            .into_iter()
            .filter(|(_, v)| !v.public_prefixes.is_empty())
            .map(|(k, v)| {
                let validated: Vec<String> = v
                    .public_prefixes
                    .iter()
                    .filter_map(|p| {
                        // Route through the single shared validator so the
                        // snapshot can't drift from the registry. The
                        // registry reaches IAM authz, the snapshot reaches
                        // the anonymous-admission path; a drift would let
                        // `"/"` be public in one surface but not the other.
                        // This surface discards rejections silently (the
                        // registry already logged them at config-load).
                        match validate_and_normalize_prefix(p) {
                            PrefixOutcome::Accept(normalized) => Some(normalized),
                            _ => None,
                        }
                    })
                    .collect();
                (k.to_ascii_lowercase(), validated)
            })
            .filter(|(_, v)| !v.is_empty())
            .collect();
        Self { entries }
    }

    /// Check if an object key is publicly readable (GET/HEAD).
    pub fn is_public_read(&self, bucket: &str, key: &str) -> bool {
        self.entries
            .get(bucket)
            .map(|prefixes| prefixes.iter().any(|p| key_matches_prefix(key, p)))
            .unwrap_or(false)
    }

    /// Check if a LIST request prefix overlaps with any public prefix.
    pub fn list_overlaps_public(&self, bucket: &str, requested_prefix: &str) -> bool {
        self.entries
            .get(bucket)
            .map(|prefixes| {
                prefixes.iter().any(|pp| {
                    key_matches_prefix(requested_prefix, pp) || pp.starts_with(requested_prefix)
                })
            })
            .unwrap_or(false)
    }

    /// Get the public prefixes for a bucket.
    pub fn public_prefixes_for_bucket(&self, bucket: &str) -> &[String] {
        self.entries
            .get(bucket)
            .map(|v| v.as_slice())
            .unwrap_or(&[])
    }

    /// True if any public prefix is configured.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

/// Type alias for the shared, hot-swappable public prefix snapshot.
pub type SharedPublicPrefixSnapshot = std::sync::Arc<arc_swap::ArcSwap<PublicPrefixSnapshot>>;

#[cfg(test)]
mod tests {

    /// Issue #116 P0.3: an unknown bucket field fails the load and names
    /// the field, so a binary older than a
    /// future bucket field refuses it instead of dropping it.
    #[test]
    fn an_unknown_bucket_field_is_refused_and_named() {
        let sectioned = "storage:\n  filesystem: /tmp/p116\n  buckets:\n    db-archive:\n      \
                         retention_days: 30\n";
        let err = crate::config::Config::from_yaml_str(sectioned)
            .expect_err("an unknown bucket field must not load")
            .to_string();
        assert!(
            err.contains("retention_days"),
            "the error names the field: {err}"
        );
    }

    /// Every documented bucket field (and the `public: true` shorthand)
    /// still loads.
    #[test]
    fn every_documented_bucket_field_loads() {
        let yaml = "storage:\n  backends:\n  - name: local-disk\n    \
                    type: filesystem\n    path: /tmp/p116b\n  buckets:\n    releases:\n      \
                    compression: false\n      max_delta_ratio: 0.5\n      backend: local-disk\n      \
                    alias: releases-2026\n      public_prefixes: [builds/]\n      \
                    quota_bytes: 1000\n    downloads:\n      public: true\n      \
                    replication_target_only: true\n    db-archive:\n      \
                    backend: local-disk\n      encryption: {mode: none}\n";
        let cfg = crate::config::Config::from_yaml_str(yaml).unwrap();
        let r = &cfg.buckets["releases"];
        assert_eq!(r.compression, Some(false));
        assert_eq!(r.alias.as_deref(), Some("releases-2026"));
        assert_eq!(r.quota_bytes, Some(1000));
        assert!(cfg.buckets["downloads"].replication_target_only);
    }
    /// Unset overrides stay out of the persisted YAML (they were written as
    /// `compression: null` / `max_delta_ratio: null` for every bucket).
    #[test]
    fn unset_overrides_are_not_serialized() {
        let yaml = serde_yaml::to_string(&BucketPolicyConfig {
            backend: Some("local-disk".into()),
            ..Default::default()
        })
        .unwrap();
        assert_eq!(yaml.trim(), "backend: local-disk");
    }

    use super::*;

    #[test]
    fn test_defaults_when_no_override() {
        let registry = BucketPolicyRegistry::new(HashMap::new(), 0.75);
        assert!(registry.compression_enabled("any-bucket"));
        assert!((registry.max_delta_ratio("any-bucket") - 0.75).abs() < f32::EPSILON);
    }

    #[test]
    fn delta_extensions_change_one_buckets_file_types() {
        let mut models: BucketPolicyConfig =
            serde_yaml::from_str("delta_extensions:\n  add: [.PKL, tar.zst]\n  remove: [bin]\n")
                .unwrap();
        models.normalize().unwrap();
        let exts = models.delta_extensions.as_ref().unwrap();
        assert_eq!(exts.add, ["pkl", "tar.zst"]);
        assert_eq!(exts.remove, ["bin"]);
        let registry = BucketPolicyRegistry::new([("models".to_string(), models)], 0.75);
        assert!(registry.is_delta_eligible("models", "a/model.pkl"));
        assert!(registry.is_delta_eligible("models", "a/x.tar.zst"));
        assert!(!registry.is_delta_eligible("models", "fw.bin"));
        // Other buckets keep the built-in list.
        assert!(registry.is_delta_eligible("releases", "fw.bin"));
        assert!(!registry.is_delta_eligible("releases", "a/model.pkl"));
    }

    #[test]
    fn delta_extensions_refuse_bad_entries_at_load() {
        for (yaml, needle) in [
            ("delta_extensions:\n  add: [a/b]\n", "delta_extensions.add"),
            (
                "delta_extensions:\n  remove: [sha256]\n",
                "checksum sidecars",
            ),
            (
                "delta_extensions:\n  add: [bin]\n  remove: [.BIN]\n",
                "both",
            ),
        ] {
            let mut p: BucketPolicyConfig = serde_yaml::from_str(yaml).unwrap();
            let err = p.normalize().unwrap_err();
            assert!(err.contains(needle), "{yaml}: {err}");
        }
        assert!(
            serde_yaml::from_str::<BucketPolicyConfig>("delta_extensions:\n  added: [x]\n")
                .is_err()
        );
        // Empty lists say nothing: the override disappears from the export.
        let mut p: BucketPolicyConfig =
            serde_yaml::from_str("delta_extensions: {add: [], remove: []}\n").unwrap();
        p.normalize().unwrap();
        assert_eq!(p.delta_extensions, None);
    }

    #[test]
    fn test_compression_disabled() {
        let mut policies = HashMap::new();
        policies.insert(
            "no-compress".into(),
            BucketPolicyConfig {
                compression: Some(false),
                ..Default::default()
            },
        );
        let registry = BucketPolicyRegistry::new(policies, 0.75);
        assert!(!registry.compression_enabled("no-compress"));
        assert!(registry.compression_enabled("other-bucket"));
    }

    #[test]
    fn test_per_bucket_ratio() {
        let mut policies = HashMap::new();
        policies.insert(
            "aggressive".into(),
            BucketPolicyConfig {
                max_delta_ratio: Some(0.95),
                ..Default::default()
            },
        );
        let registry = BucketPolicyRegistry::new(policies, 0.75);
        assert!((registry.max_delta_ratio("aggressive") - 0.95).abs() < f32::EPSILON);
        assert!((registry.max_delta_ratio("default-bucket") - 0.75).abs() < f32::EPSILON);
    }

    #[test]
    fn test_resolve_backend_default() {
        let registry = BucketPolicyRegistry::new(HashMap::new(), 0.75);
        let (backend, real) = registry.resolve_backend("any-bucket");
        assert_eq!(backend, None);
        assert_eq!(real, "any-bucket");
    }

    #[test]
    fn test_resolve_backend_explicit() {
        let mut policies = HashMap::new();
        policies.insert(
            "archive".into(),
            BucketPolicyConfig {
                backend: Some("hetzner".into()),
                alias: Some("prod-archive".into()),
                ..Default::default()
            },
        );
        let registry = BucketPolicyRegistry::new(policies, 0.75);
        let (backend, real) = registry.resolve_backend("archive");
        assert_eq!(backend, Some("hetzner"));
        assert_eq!(real, "prod-archive");
    }

    #[test]
    fn test_resolve_backend_no_alias() {
        let mut policies = HashMap::new();
        policies.insert(
            "dev-data".into(),
            BucketPolicyConfig {
                backend: Some("local".into()),
                ..Default::default()
            },
        );
        let registry = BucketPolicyRegistry::new(policies, 0.75);
        let (backend, real) = registry.resolve_backend("dev-data");
        assert_eq!(backend, Some("local"));
        assert_eq!(real, "dev-data");
    }

    #[test]
    fn the_coordination_bucket_is_reserved_case_insensitively() {
        let none = BucketPolicyRegistry::new(HashMap::new(), 0.75);
        assert!(!none.is_reserved("dgp-sync"));
        let empty = BucketPolicyRegistry::new(HashMap::new(), 0.75).with_reserved_bucket(Some(" "));
        assert!(!empty.is_reserved(""));
        let reg =
            BucketPolicyRegistry::new(HashMap::new(), 0.75).with_reserved_bucket(Some("DGP-Sync"));
        assert!(reg.is_reserved("dgp-sync"));
        assert!(reg.is_reserved("DGP-SYNC"));
        assert!(!reg.is_reserved("dgp-sync2"));
        let reason = reg.reserved_bucket_reason("dgp-sync").unwrap();
        assert!(reason.contains("config_sync_bucket"), "{reason}");
        assert!(reg.reserved_bucket_reason("releases").is_none());
        // A changed bucket waiting for a restart: both stay reserved.
        let both = reg.with_reserved_bucket(Some("dgp-sync-new"));
        assert!(both.is_reserved("dgp-sync") && both.is_reserved("DGP-SYNC-NEW"));
    }

    // ── replication_target_only write gate (incl. the alias hole) ──

    fn marked(alias: Option<&str>, backend: Option<&str>) -> BucketPolicyConfig {
        BucketPolicyConfig {
            replication_target_only: true,
            alias: alias.map(String::from),
            backend: backend.map(String::from),
            ..Default::default()
        }
    }

    #[test]
    fn client_write_block_reason_covers_configured_and_alias_names() {
        let mut policies = HashMap::new();
        // Marked bucket with an alias on a NAMED backend — the alias hole:
        // an unconfigured request to `real-mirror` resolves onto this storage.
        policies.insert("mirror".into(), marked(Some("real-mirror"), Some("b2")));
        // Marked bucket WITHOUT an alias — real name == virtual name.
        policies.insert("plain-mirror".into(), marked(None, None));
        let reg = BucketPolicyRegistry::new(policies, 0.75);

        // (a) Configured marked name → blocked with the original message.
        let r = reg.client_write_block_reason("mirror").expect("blocked");
        assert!(r.contains("replication targets only"), "{r}");

        // (b) Unconfigured name equal to the alias → blocked (the hole).
        let r = reg
            .client_write_block_reason("real-mirror")
            .expect("alias hole must be blocked");
        assert!(r.contains("maps to the storage"), "{r}");

        // (c) Case-insensitive on both paths.
        assert!(reg.client_write_block_reason("REAL-MIRROR").is_some());
        assert!(reg.client_write_block_reason("Mirror").is_some());

        // (d) No-alias marked bucket: real name == virtual name → the direct
        //     marker path fires (original message, not the collision one).
        let r = reg
            .client_write_block_reason("plain-mirror")
            .expect("blocked");
        assert!(r.contains("replication targets only"), "{r}");

        // (e) An unrelated unconfigured name is allowed.
        assert!(reg.client_write_block_reason("some-other-bucket").is_none());
    }

    #[test]
    fn client_write_block_reason_exempts_explicitly_configured_colliding_name() {
        let mut policies = HashMap::new();
        // Marked bucket whose real storage name is `shared-data`.
        policies.insert("mirror".into(), marked(Some("shared-data"), Some("b2")));
        // A genuinely DIFFERENT bucket that happens to share that name but has
        // its own explicit route — it resolves to `local`, never the mirror.
        policies.insert(
            "shared-data".into(),
            BucketPolicyConfig {
                backend: Some("local".into()),
                ..Default::default()
            },
        );
        let reg = BucketPolicyRegistry::new(policies, 0.75);

        // The explicitly-configured name is NOT blocked — the escape hatch the
        // collision message advertises actually works.
        assert!(
            reg.client_write_block_reason("shared-data").is_none(),
            "a name with its own backend route must not be blocked"
        );
        // The mirror's virtual name is still blocked (control).
        assert!(reg.client_write_block_reason("mirror").is_some());
    }

    #[test]
    fn client_write_block_reason_allows_when_no_markers() {
        let mut policies = HashMap::new();
        policies.insert(
            "normal".into(),
            BucketPolicyConfig {
                backend: Some("local".into()),
                ..Default::default()
            },
        );
        let reg = BucketPolicyRegistry::new(policies, 0.75);
        assert!(reg.client_write_block_reason("normal").is_none());
        assert!(reg.client_write_block_reason("real-mirror").is_none());
    }

    // ── Public prefix tests (via PublicPrefixSnapshot — the production path) ──

    fn policy_with_public(prefixes: Vec<&str>) -> BucketPolicyConfig {
        BucketPolicyConfig {
            public_prefixes: prefixes.into_iter().map(String::from).collect(),
            ..Default::default()
        }
    }

    /// Build a snapshot from raw policies, running them through BucketPolicyRegistry
    /// validation first (leading-slash strip, dotdot rejection, bucket lowercasing)
    /// to match the production flow.
    fn snapshot_from(policies: HashMap<String, BucketPolicyConfig>) -> PublicPrefixSnapshot {
        let reg = BucketPolicyRegistry::new(policies, 0.75);
        PublicPrefixSnapshot::from_config(reg.policies())
    }

    #[test]
    fn test_public_prefix_basic() {
        let mut policies = HashMap::new();
        policies.insert("releases".into(), policy_with_public(vec!["builds/"]));
        let snap = snapshot_from(policies);
        assert!(snap.is_public_read("releases", "builds/v1.zip"));
        assert!(snap.is_public_read("releases", "builds/subdir/file.txt"));
    }

    #[test]
    fn test_public_prefix_no_match() {
        let mut policies = HashMap::new();
        policies.insert("releases".into(), policy_with_public(vec!["builds/"]));
        let snap = snapshot_from(policies);
        assert!(!snap.is_public_read("releases", "secret/data.zip"));
        assert!(!snap.is_public_read("releases", "other.txt"));
    }

    #[test]
    fn test_public_prefix_boundary() {
        // "pub/" must NOT match "public/"
        let mut policies = HashMap::new();
        policies.insert("test".into(), policy_with_public(vec!["pub/"]));
        let snap = snapshot_from(policies);
        assert!(snap.is_public_read("test", "pub/file.txt"));
        assert!(!snap.is_public_read("test", "public/file.txt"));
        assert!(!snap.is_public_read("test", "pubdata/file.txt"));
    }

    #[test]
    fn test_public_prefix_exact_key() {
        let mut policies = HashMap::new();
        policies.insert("test".into(), policy_with_public(vec!["builds/"]));
        let snap = snapshot_from(policies);
        assert!(snap.is_public_read("test", "builds/"));
    }

    /// Adversarial: operator typo `public_prefixes: ["builds"]`
    /// (no trailing slash) MUST NOT expose `builds-internal/secret`.
    /// The snapshot's validation drops the prefix entirely rather
    /// than letting raw `starts_with` leak siblings.
    #[test]
    fn test_public_prefix_without_trailing_slash_is_rejected() {
        let mut policies = HashMap::new();
        policies.insert("test".into(), policy_with_public(vec!["builds"]));
        let snap = snapshot_from(policies);
        // The prefix is rejected during snapshot build → bucket has
        // no public prefixes → no key is publicly readable.
        assert!(
            snap.public_prefixes_for_bucket("test").is_empty(),
            "non-empty prefix without trailing '/' must be rejected"
        );
        assert!(!snap.is_public_read("test", "builds/foo.txt"));
        assert!(!snap.is_public_read("test", "builds-internal/secret.zip"));
        assert!(!snap.is_public_read("test", "buildszzz"));
    }

    /// Sibling test: with `["builds/"]` the legit case still works
    /// AND the look-alike sibling is blocked.
    #[test]
    fn test_public_prefix_with_trailing_slash_blocks_siblings() {
        let mut policies = HashMap::new();
        policies.insert("test".into(), policy_with_public(vec!["builds/"]));
        let snap = snapshot_from(policies);
        assert!(snap.is_public_read("test", "builds/foo.txt"));
        assert!(!snap.is_public_read("test", "builds-internal/secret.zip"));
        assert!(!snap.is_public_read("test", "buildszzz"));
    }

    /// Empty-string prefix remains the documented "whole bucket
    /// public" shorthand.
    #[test]
    fn test_public_prefix_empty_means_whole_bucket() {
        let mut policies = HashMap::new();
        policies.insert("test".into(), policy_with_public(vec![""]));
        let snap = snapshot_from(policies);
        assert!(snap.is_public_read("test", "anything"));
        assert!(snap.is_public_read("test", "deep/nested/path.txt"));
    }

    #[test]
    fn test_public_prefix_empty_no_public() {
        let snap = snapshot_from(HashMap::new());
        assert!(!snap.is_public_read("any", "any/key"));
        assert!(snap.is_empty());
    }

    #[test]
    fn test_public_prefix_entire_bucket() {
        let mut policies = HashMap::new();
        policies.insert("open".into(), policy_with_public(vec![""]));
        let snap = snapshot_from(policies);
        assert!(snap.is_public_read("open", "anything"));
        assert!(snap.is_public_read("open", "deep/nested/path.zip"));
        assert!(!snap.is_empty());
    }

    #[test]
    fn test_public_prefix_multiple() {
        let mut policies = HashMap::new();
        policies.insert("test".into(), policy_with_public(vec!["builds/", "docs/"]));
        let snap = snapshot_from(policies);
        assert!(snap.is_public_read("test", "builds/v1.zip"));
        assert!(snap.is_public_read("test", "docs/readme.md"));
        assert!(!snap.is_public_read("test", "secret/key"));
    }

    #[test]
    fn test_public_prefix_validation_dotdot() {
        let mut policies = HashMap::new();
        policies.insert("test".into(), policy_with_public(vec!["../etc/", "ok/"]));
        // Registry validation strips "../etc/", keeps "ok/"
        let snap = snapshot_from(policies);
        assert!(!snap.is_public_read("test", "../etc/passwd"));
        assert!(snap.is_public_read("test", "ok/file"));
    }

    #[test]
    fn test_public_prefix_normalization_leading_slash() {
        let mut policies = HashMap::new();
        policies.insert("test".into(), policy_with_public(vec!["/builds/"]));
        // Registry strips leading "/" → matches "builds/"
        let snap = snapshot_from(policies);
        assert!(snap.is_public_read("test", "builds/v1.zip"));
    }

    #[test]
    fn test_public_prefix_case_sensitivity() {
        let mut policies = HashMap::new();
        policies.insert("MyBucket".into(), policy_with_public(vec!["Builds/"]));
        // Registry lowercases bucket name, prefix preserved as-is
        let snap = snapshot_from(policies);
        assert!(snap.is_public_read("mybucket", "Builds/v1.zip"));
        assert!(!snap.is_public_read("mybucket", "builds/v1.zip")); // case-sensitive prefix
    }

    #[test]
    fn test_list_overlaps_narrower() {
        let mut policies = HashMap::new();
        policies.insert("test".into(), policy_with_public(vec!["builds/"]));
        let snap = snapshot_from(policies);
        assert!(snap.list_overlaps_public("test", "builds/v2/"));
    }

    #[test]
    fn test_list_overlaps_broader() {
        let mut policies = HashMap::new();
        policies.insert("test".into(), policy_with_public(vec!["builds/"]));
        let snap = snapshot_from(policies);
        assert!(snap.list_overlaps_public("test", ""));
    }

    #[test]
    fn test_list_overlaps_disjoint() {
        let mut policies = HashMap::new();
        policies.insert("test".into(), policy_with_public(vec!["builds/"]));
        let snap = snapshot_from(policies);
        assert!(!snap.list_overlaps_public("test", "secret/"));
    }

    #[test]
    fn test_list_overlaps_exact() {
        let mut policies = HashMap::new();
        policies.insert("test".into(), policy_with_public(vec!["builds/"]));
        let snap = snapshot_from(policies);
        assert!(snap.list_overlaps_public("test", "builds/"));
    }

    #[test]
    fn test_public_prefix_snapshot_multi() {
        let mut policies = HashMap::new();
        policies.insert(
            "releases".into(),
            BucketPolicyConfig {
                public_prefixes: vec!["builds/".into(), "docs/".into()],
                ..Default::default()
            },
        );
        let snap = PublicPrefixSnapshot::from_config(&policies);
        assert!(!snap.is_empty());
        assert!(snap.is_public_read("releases", "builds/v1.zip"));
        assert!(snap.is_public_read("releases", "docs/readme.md"));
        assert!(!snap.is_public_read("releases", "secret/data"));
        assert!(!snap.is_public_read("other-bucket", "builds/v1.zip"));
        assert_eq!(snap.public_prefixes_for_bucket("releases").len(), 2);
        assert_eq!(snap.public_prefixes_for_bucket("other").len(), 0);
    }

    #[test]
    fn test_public_prefix_snapshot_empty() {
        let snap = PublicPrefixSnapshot::from_config(&HashMap::new());
        assert!(snap.is_empty());
        assert!(!snap.is_public_read("any", "any"));
    }

    #[test]
    fn test_routing_table() {
        let mut policies = HashMap::new();
        policies.insert(
            "archive".into(),
            BucketPolicyConfig {
                backend: Some("hetzner".into()),
                alias: Some("prod-archive".into()),
                ..Default::default()
            },
        );
        policies.insert(
            "plain".into(),
            BucketPolicyConfig {
                compression: Some(false),
                ..Default::default()
            },
        );
        let registry = BucketPolicyRegistry::new(policies, 0.75);
        let table = registry.routing_table();
        assert_eq!(table.len(), 1); // Only "archive" has a backend
        assert_eq!(
            table.get("archive"),
            Some(&("hetzner".to_string(), Some("prod-archive".to_string())))
        );
    }

    // ── Quota tests ──

    #[test]
    fn test_quota_bytes_none_when_not_set() {
        let reg = BucketPolicyRegistry::new(HashMap::new(), 0.75);
        assert_eq!(reg.quota_bytes("any-bucket"), None);
    }

    #[test]
    fn test_quota_bytes_returns_value() {
        let mut policies = HashMap::new();
        policies.insert(
            "limited".into(),
            BucketPolicyConfig {
                quota_bytes: Some(10 * 1024 * 1024 * 1024), // 10 GB
                ..Default::default()
            },
        );
        let reg = BucketPolicyRegistry::new(policies, 0.75);
        assert_eq!(reg.quota_bytes("limited"), Some(10 * 1024 * 1024 * 1024));
        assert_eq!(reg.quota_bytes("other"), None);
    }

    #[test]
    fn test_quota_bytes_zero() {
        let mut policies = HashMap::new();
        policies.insert(
            "frozen".into(),
            BucketPolicyConfig {
                quota_bytes: Some(0),
                ..Default::default()
            },
        );
        let reg = BucketPolicyRegistry::new(policies, 0.75);
        assert_eq!(reg.quota_bytes("frozen"), Some(0));
    }

    #[test]
    fn test_quota_bytes_yaml_roundtrip() {
        let policy = BucketPolicyConfig {
            quota_bytes: Some(5368709120), // 5 GB
            compression: Some(true),
            ..Default::default()
        };
        let yaml_str = serde_yaml::to_string(&policy).unwrap();
        assert!(yaml_str.contains("quota_bytes: 5368709120"));

        let parsed: BucketPolicyConfig = serde_yaml::from_str(&yaml_str).unwrap();
        assert_eq!(parsed.quota_bytes, Some(5368709120));
    }

    #[test]
    fn test_quota_bytes_skip_serializing_when_none() {
        let policy = BucketPolicyConfig {
            compression: Some(true),
            ..Default::default()
        };
        let yaml_str = serde_yaml::to_string(&policy).unwrap();
        assert!(!yaml_str.contains("quota_bytes"));
    }

    // ── Phase 3b.1: `public: true` shorthand ────────────────────────────

    #[test]
    fn test_public_shorthand_expands_to_empty_prefix() {
        // `public: true` alone expands to the "entire bucket is public"
        // sentinel (empty-string prefix) that the snapshot already
        // consumes. No evaluator change needed.
        let mut policy = BucketPolicyConfig {
            public: Some(true),
            ..Default::default()
        };
        policy.normalize().unwrap();
        assert_eq!(policy.public_prefixes, vec![String::new()]);
        // The shorthand marker survives normalization so the canonical
        // exporter can round-trip it back to `public: true`.
        assert_eq!(policy.public, Some(true));
    }

    #[test]
    fn test_public_shorthand_conflict_with_explicit_prefixes_is_error() {
        // Setting BOTH `public: true` and `public_prefixes: [...]` is
        // operator error — two sources of truth for the same semantics.
        let mut policy = BucketPolicyConfig {
            public: Some(true),
            public_prefixes: vec!["releases/".into()],
            ..Default::default()
        };
        let err = policy
            .normalize()
            .expect_err("public: true + non-empty public_prefixes must be rejected");
        assert!(
            err.contains("public: true") && err.contains("public_prefixes"),
            "error must name both conflicting fields, got: {err}"
        );
    }

    #[test]
    fn test_public_false_is_noop() {
        // `public: false` is valid — just means "not public". The
        // explicit-false is normalised to None so round-tripped YAML
        // stays minimal (absence = default).
        let mut policy = BucketPolicyConfig {
            public: Some(false),
            ..Default::default()
        };
        policy.normalize().unwrap();
        assert!(policy.public_prefixes.is_empty());
        assert_eq!(policy.public, None);
    }

    #[test]
    fn test_public_absent_is_noop() {
        let mut policy = BucketPolicyConfig::default();
        let before = policy.clone();
        policy.normalize().unwrap();
        assert_eq!(policy, before);
    }

    #[test]
    fn test_public_shorthand_roundtrip_via_collapse() {
        // Canonical → shorthand → canonical round-trip is stable.
        let canonical = BucketPolicyConfig {
            public_prefixes: vec![String::new()],
            ..Default::default()
        };
        let shorthand = canonical.collapse_to_shorthand();
        assert_eq!(shorthand.public, Some(true));
        assert!(shorthand.public_prefixes.is_empty());

        // And re-normalising the shorthand gets back to the canonical form.
        let mut roundtripped = shorthand.clone();
        roundtripped.normalize().unwrap();
        assert_eq!(roundtripped.public_prefixes, vec![String::new()]);
    }

    #[test]
    fn test_collapse_leaves_specific_prefixes_alone() {
        // A policy with specific prefixes must NOT be collapsed — the
        // shorthand is only unambiguous for the `[""]` expansion.
        let policy = BucketPolicyConfig {
            public_prefixes: vec!["releases/".into(), "docs/".into()],
            ..Default::default()
        };
        let collapsed = policy.collapse_to_shorthand();
        assert!(collapsed.public.is_none());
        assert_eq!(
            collapsed.public_prefixes,
            vec!["releases/".to_string(), "docs/".to_string()]
        );
    }

    #[test]
    fn test_collapse_leaves_single_non_empty_prefix_alone() {
        // `[""]` and `["foo/"]` mean different things; only the former
        // collapses to `public: true`.
        let policy = BucketPolicyConfig {
            public_prefixes: vec!["foo/".into()],
            ..Default::default()
        };
        let collapsed = policy.collapse_to_shorthand();
        assert!(collapsed.public.is_none());
        assert_eq!(collapsed.public_prefixes, vec!["foo/".to_string()]);
    }

    #[test]
    fn test_normalize_is_idempotent() {
        // Adversarial review found this: calling normalize() twice on
        // the same policy must not fail. After expansion, state is
        // `public: Some(true) + public_prefixes: [""]`, which in
        // earlier drafts tripped the "two sources of truth" error on
        // the second call. The fix recognises the post-expansion
        // state and leaves it alone.
        let mut policy = BucketPolicyConfig {
            public: Some(true),
            ..Default::default()
        };
        policy.normalize().unwrap();
        let after_first = policy.clone();
        policy.normalize().unwrap();
        assert_eq!(policy, after_first, "normalize() must be idempotent");
    }

    #[test]
    fn test_normalize_idempotent_on_specific_prefixes() {
        let mut policy = BucketPolicyConfig {
            public_prefixes: vec!["releases/".into()],
            ..Default::default()
        };
        policy.normalize().unwrap();
        let after_first = policy.clone();
        policy.normalize().unwrap();
        assert_eq!(policy, after_first);
    }

    #[test]
    fn bare_slash_public_prefix_is_rejected_not_silently_promoted() {
        // Regression: `public_prefixes: ["/"]` used to strip to `""`
        // and silently become "entire bucket public" (with only a
        // warn-level log). That's too close to typo territory — an
        // operator writing `"/"` probably meant "root of the bucket",
        // not "the whole bucket". Rejecting bare slashes forces the
        // operator to use `public: true` or an explicit empty string
        // if that's what they really want.
        let mut cfg = HashMap::new();
        cfg.insert(
            "b".to_string(),
            BucketPolicyConfig {
                public_prefixes: vec!["/".to_string()],
                ..Default::default()
            },
        );
        let registry = BucketPolicyRegistry::new(cfg, 0.75);
        let policy = registry
            .policies()
            .get("b")
            .expect("bucket must be present");
        assert!(
            policy.public_prefixes.is_empty(),
            "bare-slash prefix must be dropped, not promoted to entire-bucket-public; got {:?}",
            policy.public_prefixes
        );
    }

    #[test]
    fn bare_double_and_triple_slash_public_prefixes_rejected() {
        // `"//"` already passes through the `contains("//")` filter,
        // but add an explicit test so regressions on the bare-slash
        // rejection branch are caught.
        for variant in ["//", "///", "////"] {
            let mut cfg = HashMap::new();
            cfg.insert(
                "b".to_string(),
                BucketPolicyConfig {
                    public_prefixes: vec![variant.to_string()],
                    ..Default::default()
                },
            );
            let registry = BucketPolicyRegistry::new(cfg, 0.75);
            let policy = registry
                .policies()
                .get("b")
                .expect("bucket must be present");
            assert!(
                policy.public_prefixes.is_empty(),
                "variant {:?} must be rejected",
                variant
            );
        }
    }

    #[test]
    fn explicit_empty_string_entire_bucket_public_still_works() {
        // `public_prefixes: [""]` is the canonical "entire bucket"
        // form (what `public: true` expands to). It must survive the
        // bare-slash rejection logic.
        let mut cfg = HashMap::new();
        cfg.insert(
            "b".to_string(),
            BucketPolicyConfig {
                public_prefixes: vec!["".to_string()],
                ..Default::default()
            },
        );
        let registry = BucketPolicyRegistry::new(cfg, 0.75);
        let policy = registry
            .policies()
            .get("b")
            .expect("bucket must be present");
        assert_eq!(policy.public_prefixes, vec!["".to_string()]);
    }

    #[test]
    fn snapshot_rejects_bare_slash_in_parallel_with_registry() {
        // Snapshot and registry must stay in lockstep; a drift would
        // let "/" be public in one surface but not the other.
        let mut cfg = HashMap::new();
        cfg.insert(
            "b".to_string(),
            BucketPolicyConfig {
                public_prefixes: vec!["/".to_string()],
                ..Default::default()
            },
        );
        let snap = PublicPrefixSnapshot::from_config(&cfg);
        assert!(
            snap.public_prefixes_for_bucket("b").is_empty(),
            "snapshot must also reject bare slash"
        );
    }
}

#[cfg(test)]
mod prefix_normalize_proptests {
    use super::{validate_and_normalize_prefix, PrefixOutcome};
    use proptest::prelude::*;

    proptest! {
        /// Never panics on arbitrary input.
        #[test]
        fn never_panics(s in ".{0,120}") {
            let _ = validate_and_normalize_prefix(&s);
        }

        /// IDEMPOTENCE: feeding an accepted+normalized prefix back through the
        /// validator yields the SAME accepted value. Normalization is a
        /// fixpoint — the contract the double-apply admin PATCH path relies on.
        #[test]
        fn accept_is_idempotent(s in "[a-zA-Z0-9._/-]{0,60}") {
            if let PrefixOutcome::Accept(norm) = validate_and_normalize_prefix(&s) {
                match validate_and_normalize_prefix(&norm) {
                    PrefixOutcome::Accept(again) => prop_assert_eq!(norm, again),
                    _ => prop_assert!(false, "re-normalizing an accepted prefix changed the outcome"),
                }
            }
        }

        /// A dangerous pattern (`..`, NUL, `//`) is never Accepted, whatever the
        /// leading slashes — the security-relevant property.
        #[test]
        fn dangerous_never_accepted(s in "[a-z/]{0,20}") {
            let attempt = format!("{s}../x/");
            if let PrefixOutcome::Accept(p) = validate_and_normalize_prefix(&attempt) {
                prop_assert!(!p.contains(".."), "accepted a `..`-bearing prefix: {p:?}");
            }
        }
    }
}
