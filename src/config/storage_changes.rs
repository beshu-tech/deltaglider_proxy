// SPDX-License-Identifier: BUSL-1.1

//! Where a config serves the stored objects of a bucket, and THE judge of a
//! change to it: [`Config::storage_changes`]. A pure diff of the old and the
//! new config (no probe, no listing): each row is one config delta with one
//! owner subject, and a forward admin write passes only when the request
//! confirms every row (header [`CONFIRM_STORAGE_CHANGE_HEADER`]). Nothing in
//! this rule deletes data; a row says that objects may not be served.

use super::*;

/// The request header that confirms storage rows: tokens, or exactly one `all@<digest>`.
pub const CONFIRM_STORAGE_CHANGE_HEADER: &str = "x-dgp-confirm-storage-change";

/// The prefix of the one-value confirmation of every row of a refusal.
pub const CONFIRM_ALL_PREFIX: &str = "all@";

/// What a storage row names.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum StorageRowClass {
    /// A bucket's own route or alias moves it.
    Bucket,
    /// A backend is removed, renamed, relocated, re-keyed, or added before a kept one.
    Backend,
    /// The default backend changes.
    DefaultRoute,
}

impl StorageRowClass {
    fn as_str(self) -> &'static str {
        match self {
            Self::Bucket => "bucket",
            Self::Backend => "backend",
            Self::DefaultRoute => "default_route",
        }
    }
}

/// One change of where stored objects are served. The refusal body carries
/// these as `storage_changes`; a client echoes `token` verbatim.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct StorageRow {
    pub class: StorageRowClass,
    /// The display name of the subject (`bucket 'x'`, `backend 'b'`, `the default backend`).
    pub subject: String,
    /// The confirmation token: the subject, percent-encoded outside `[A-Za-z0-9._:-]`.
    pub token: String,
    /// What the row covers: configured buckets, then the "named or not" wording.
    pub covers: Vec<String>,
    pub before: String,
    pub after: String,
    /// The request confirms this row.
    pub confirmed: bool,
    /// An added backend that the router asks before kept backends (it may hide their buckets).
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub shadows: bool,
    /// Key ids whose objects the new config cannot read here (sorted, deduped).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub unreadable_key_ids: Vec<String>,
    /// The objects stay at the same storage; only the keys that read them change.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub same_storage: bool,
    /// The buckets of `covers` with a public prefix in the new config: keyless requests read the new place.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub public_buckets: Vec<String>,
    /// The configured buckets in `covers` (the notes rule reads them).
    #[serde(skip)]
    pub buckets: Vec<String>,
    /// A bucket row whose new or old route names another real bucket (an alias).
    #[serde(skip)]
    pub aliased: bool,
}

/// The identity of a backend's storage: where it points and as whom. Never
/// its encryption (key gates judge that) and never a secret.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StorageLocation {
    /// `filesystem <path>` or `s3 <endpoint>`.
    pub place: String,
    pub access_key_id: Option<String>,
}

impl StorageLocation {
    /// Exhaustive with no `..`: a new field of [`BackendConfig`] must be classified here.
    pub fn of(backend: &BackendConfig) -> Self {
        match backend {
            BackendConfig::Filesystem { path } => Self {
                place: format!("filesystem {}", path.display()),
                access_key_id: None,
            },
            BackendConfig::S3 {
                endpoint,
                region: _,
                force_path_style: _,
                access_key_id,
                secret_access_key: _,
                allow_local: _,
                session_token: _,
            } => Self {
                place: format!(
                    "s3 {}",
                    endpoint
                        .as_deref()
                        .map_or_else(|| "(AWS default)".to_string(), normalize_endpoint)
                ),
                access_key_id: access_key_id.clone(),
            },
        }
    }
}

/// Pure: the endpoint with only the scheme and the host lowercased and a trailing `/` cut.
fn normalize_endpoint(endpoint: &str) -> String {
    let e = endpoint.trim();
    let (scheme, rest) = match e.find("://") {
        Some(i) => (e[..i].to_ascii_lowercase() + "://", &e[i + 3..]),
        None => (String::new(), e),
    };
    let (host, path) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, ""),
    };
    format!(
        "{scheme}{}{}",
        host.to_ascii_lowercase(),
        path.trim_end_matches('/')
    )
}

/// Pure: `raw` percent-encoded outside `[A-Za-z0-9._:-]`.
pub fn encode_token(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for b in raw.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'-') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// Pure: the inverse of [`encode_token`]; a malformed escape stays as written.
pub fn decode_token(token: &str) -> String {
    let bytes = token.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).ok();
            if let Some(b) = hex.and_then(|h| u8::from_str_radix(h, 16).ok()) {
                out.push(b);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Pure: `key id 'a'` or `key ids 'a', 'b'`; empty for no id.
fn key_ids_text(ids: &[String]) -> String {
    let quoted: Vec<String> = ids.iter().map(|i| format!("'{i}'")).collect();
    match quoted.len() {
        0 => String::new(),
        1 => format!("key id {}", quoted[0]),
        _ => format!("key ids {}", quoted.join(", ")),
    }
}

fn capitalize(s: &str) -> String {
    let mut c = s.chars();
    c.next()
        .map(|f| f.to_uppercase().chain(c).collect())
        .unwrap_or_default()
}

/// Key prints (fingerprint, key id) that can read objects at one storage.
type Prints = Vec<(String, String)>;

/// Pure: the ids of the prints in `old` that `new` does not hold, sorted and deduped.
fn lost_ids(old: &Prints, new: &Prints) -> Vec<String> {
    let mut ids: Vec<String> = old
        .iter()
        .filter(|(p, _)| !new.iter().any(|(q, _)| q == p))
        .map(|(_, id)| id.clone())
        .collect();
    ids.sort();
    ids.dedup();
    ids
}

/// What a request confirms of the storage rows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StorageConfirm {
    Tokens(Vec<String>),
    /// Every row of the refusal whose digest this is.
    All(String),
}

impl StorageConfirm {
    /// Pure: parse the (split, decoded) header values. A mixed header is refused.
    pub fn parse(mut values: Vec<String>) -> Result<Self, String> {
        // Repeated header lines with one value are one value.
        let mut seen = std::collections::HashSet::new();
        values.retain(|v| seen.insert(v.clone()));
        let all: Vec<&String> = values
            .iter()
            .filter(|v| v.starts_with(CONFIRM_ALL_PREFIX))
            .collect();
        match (all.as_slice(), values.len()) {
            ([], _) => Ok(Self::Tokens(values)),
            ([one], 1) => Ok(Self::All(one[CONFIRM_ALL_PREFIX.len()..].to_string())),
            _ => Err(format!(
                "the header `X-DGP-Confirm-Storage-Change` holds either tokens or exactly one \
                 `{CONFIRM_ALL_PREFIX}<digest>`, not both"
            )),
        }
    }

    /// True when this confirms the row `token` (encoded) of a refusal with `digest`.
    pub fn confirms(&self, token: &str, digest: &str) -> bool {
        match self {
            // Header values arrive decoded: compare with the decoded row token.
            Self::Tokens(t) => t.contains(&decode_token(token)),
            Self::All(d) => d == digest,
        }
    }
}

/// Pure: the digest of a refusal: the first 32 hex of SHA-256 over both
/// config versions and the canonical rows (sorted by token, full `covers`).
pub fn storage_digest(old_version: &str, new_version: &str, rows: &[StorageRow]) -> String {
    use sha2::{Digest, Sha256};
    let mut sorted: Vec<&StorageRow> = rows.iter().collect();
    sorted.sort_by(|a, b| a.token.cmp(&b.token));
    let mut h = Sha256::new();
    let mut field = |s: &str| {
        h.update((s.len() as u64).to_be_bytes());
        h.update(s.as_bytes());
    };
    field(old_version);
    field(new_version);
    for r in sorted {
        field(r.class.as_str());
        field(&r.token);
        field(&r.before);
        field(&r.after);
        field(if r.same_storage { "same" } else { "moved" });
        field(&r.unreadable_key_ids.len().to_string());
        for id in &r.unreadable_key_ids {
            field(id);
        }
        field(&r.covers.len().to_string());
        for c in &r.covers {
            field(c);
        }
        field(&r.public_buckets.len().to_string());
        for b in &r.public_buckets {
            field(b);
        }
    }
    hex::encode(h.finalize())[..32].to_string()
}

const EVERY_UNROUTED_THERE: &str = "every unrouted bucket that lives there, named or not";
const EVERY_UNROUTED_DEFAULT: &str =
    "every unrouted bucket the default backend holds, named or not";

impl StorageRow {
    fn new(
        class: StorageRowClass,
        subject: String,
        raw_token: String,
        before: String,
        after: String,
    ) -> Self {
        Self {
            class,
            subject,
            token: encode_token(&raw_token),
            covers: Vec::new(),
            before,
            after,
            confirmed: false,
            shadows: false,
            unreadable_key_ids: Vec::new(),
            same_storage: false,
            public_buckets: Vec::new(),
            buckets: Vec::new(),
            aliased: false,
        }
    }

    /// Pure: whether an endpoint may confirm this row as its own pin: a bucket
    /// row with no alias on either side and no key loss that covers only its own bucket.
    pub fn confirms_own_pin(&self) -> bool {
        self.class == StorageRowClass::Bucket
            && !self.aliased
            && self.unreadable_key_ids.is_empty()
            && self.buckets.len() == 1
            && self.covers.len() == 1
    }

    fn cover_buckets(&mut self, buckets: Vec<String>) {
        self.covers = buckets.iter().map(|b| format!("bucket '{b}'")).collect();
        self.buckets = buckets;
    }

    /// The sentence of the row: what moves, and that nothing is deleted.
    pub fn message(&self) -> String {
        let covered = if self.covers.is_empty() {
            String::new()
        } else {
            format!(" It covers: {}.", self.covers.join(", "))
        };
        let covered = format!("{covered}{}", self.public_text());
        let ids = key_ids_text(&self.unreadable_key_ids);
        match self.class {
            StorageRowClass::Bucket if self.same_storage => format!(
                "{} now maps to {} (before: {}). Its objects stay where they are, but the new \
                 mapping has no key for {ids}, so objects written under it are not readable until \
                 the bucket maps back. Nothing is deleted. To keep them readable, keep the old key \
                 as the bucket's legacy_key.{covered}",
                self.subject, self.after, self.before
            ),
            StorageRowClass::Bucket => format!(
                "{} now maps to {} (before: {}). Objects it holds elsewhere are not served \
                 until it maps there again. Nothing is deleted. To move objects with a bucket, \
                 use a migrate job.{}{covered}",
                self.subject,
                self.after,
                self.before,
                if ids.is_empty() {
                    String::new()
                } else {
                    format!(" The new mapping has no key for {ids}.")
                }
            ),
            StorageRowClass::Backend if self.shadows => format!(
                "{} {} (before: {}). The router asks it before the kept backends that sort after \
                 it, so an unrouted bucket that also lives on one of them is served from it, and \
                 the objects there are not served. Nothing is deleted.{covered}",
                self.subject, self.after, self.before
            ),
            StorageRowClass::Backend => format!(
                "{} {} (before: {}). Buckets that live there may hold objects, and these are \
                 not served until it points back. Nothing is deleted.{}{covered}",
                self.subject,
                self.after,
                self.before,
                if ids.is_empty() {
                    String::new()
                } else {
                    format!(
                        " {} leaves this backend: objects written under it are not readable \
                         until the key comes back. Keep a copy of it, or keep it as the \
                         backend's legacy_key.",
                        capitalize(&ids)
                    )
                }
            ),
            StorageRowClass::DefaultRoute if self.same_storage => format!(
                "the default backend changes from {} to {}. Both point to the same place, but {} \
                 has no key for {ids}, so objects written under it in buckets with no route are \
                 not readable until the default goes back. Nothing is deleted. To keep them \
                 readable, keep the old key as the backend's legacy_key.{covered}",
                self.before, self.after, self.after
            ),
            StorageRowClass::DefaultRoute => format!(
                "the default backend changes from {} to {}. Unrouted buckets that live on {} \
                 may be served from another backend. Nothing is deleted.{}{covered}",
                self.before,
                self.after,
                self.before,
                if ids.is_empty() {
                    String::new()
                } else {
                    format!(" The new default has no key for {ids}.")
                }
            ),
        }
    }

    /// Pure: the sentence for the public buckets of the row; empty for none.
    fn public_text(&self) -> String {
        let list: Vec<String> = self
            .public_buckets
            .iter()
            .map(|b| format!("bucket '{b}'"))
            .collect();
        match list.len() {
            0 => String::new(),
            1 => format!(
                " {} has a public prefix, so requests with no key then read the objects at the new place.",
                list[0]
            ),
            _ => format!(
                " {} have public prefixes, so requests with no key then read the objects at the new place.",
                list.join(", ")
            ),
        }
    }

    /// The refusal sentence of an unconfirmed row.
    pub fn refusal(&self) -> String {
        format!(
            "{} To go ahead, send the change again with the header \
             `X-DGP-Confirm-Storage-Change: {}` (`config apply --confirm-storage-change {}`)",
            self.message(),
            self.token,
            self.token
        )
    }
}

impl Config {
    /// The location of the backend `name`, when this config defines it.
    fn location_of(&self, name: &str) -> Option<StorageLocation> {
        self.backend_by_name(name).map(StorageLocation::of)
    }

    /// The storage a configured bucket hits by config: backend identity and real bucket.
    /// `None` backend: the config does not fix it (the router places the bucket).
    fn static_home(&self, bucket: &str) -> (Option<String>, Option<StorageLocation>, String) {
        let key = self.storage_key_of(bucket);
        let loc = key.backend.as_deref().and_then(|b| self.location_of(b));
        (key.backend, loc, key.real_bucket)
    }

    /// The prints of the site keys of backend `name` (none when it is not defined).
    fn site_prints(&self, name: &str) -> Prints {
        self.backends
            .iter()
            .find(|b| b.name == name)
            .map(|b| held_prints(resolve_site_keys(KeyScope::Backend(name), &b.encryption)))
            .unwrap_or_default()
    }

    /// THE prints that can read objects of `real_bucket` on `backend`: the backend's keys plus
    /// the overrides on that storage (without the block of `skip_owner`). The engine ring holds
    /// every override of the backend, so a row may name an id it still holds: never a missed loss.
    fn storage_prints(&self, backend: &str, real_bucket: &str, skip_owner: Option<&str>) -> Prints {
        let mut out = self.site_prints(backend);
        for o in self.bucket_encryption_overrides() {
            if o.backend == backend && o.real_bucket == real_bucket && Some(o.bucket) != skip_owner
            {
                out.extend(held_prints(resolve_site_keys(
                    KeyScope::Bucket(o.bucket),
                    o.config,
                )));
            }
        }
        out
    }

    /// THE backend that serves the stored objects of bucket `name` (configured in `old`)
    /// under this config. Fixed storage → its backend. Else the router's pick: the first
    /// backend of its round for this name (real bucket = name, no alias owns it) at the old
    /// PLACE, since any such backend may find the bucket (another key of one account sees it
    /// too). It serves only with the old access key id as well; another key → `None`.
    pub(crate) fn serving_backend_after(&self, old: &Config, name: &str) -> Option<String> {
        if let Some((backend, _)) = self.bucket_storage(name) {
            return Some(backend);
        }
        let (ob, oreal) = old.bucket_storage(name)?;
        let real = name.to_ascii_lowercase();
        if oreal != real {
            return None;
        }
        let place = old.location_of(&ob)?;
        let routes = crate::storage::routing::bucket_routes(
            crate::bucket_policy::routing_table_of(&self.buckets),
        );
        crate::storage::routing::probe_walk(
            &routes,
            &self.default_backend_name(),
            self.backends.iter().map(|b| b.name.as_str()),
            &real,
        )
        .into_iter()
        .find_map(|b| {
            let loc = self.location_of(&b)?;
            (loc.place == place.place).then_some((b, loc))
        })
        .and_then(|(b, loc)| (loc == place).then_some(b))
    }

    /// The prints that read the configured bucket `name` (of `old`) under this config: at the
    /// backend that serves it ([`Self::serving_backend_after`]); none when no backend does.
    fn bucket_prints_after(&self, old: &Config, name: &str) -> Prints {
        let real = self
            .bucket_storage(name)
            .map_or_else(|| name.to_ascii_lowercase(), |(_, real)| real);
        let mut out = self
            .serving_backend_after(old, name)
            .map(|backend| self.storage_prints(&backend, &real, None))
            .unwrap_or_default();
        // An override with no fixed storage is fatal; it still names its keys.
        if self.bucket_storage(name).is_none() {
            if let Some(enc) = self.buckets.get(name).and_then(|p| p.encryption.as_ref()) {
                out.extend(held_prints(resolve_site_keys(KeyScope::Bucket(name), enc)));
            }
        }
        out
    }

    /// Pure: the rename partner of each removed backend, a new backend at the same location.
    /// Keyed backends choose first; each takes the candidate that keeps its keys, then the one
    /// with the fewest keys, then by name, so the pairs do not follow the list order.
    fn rename_partners(&self, old: &Config) -> std::collections::BTreeMap<String, String> {
        let added: Vec<&NamedBackendConfig> = self
            .backends
            .iter()
            .filter(|b| old.backend_by_name(&b.name).is_none())
            .collect();
        let mut removed: Vec<(&NamedBackendConfig, Prints)> = old
            .backends
            .iter()
            .filter(|o| self.backend_by_name(&o.name).is_none())
            .map(|o| (o, old.site_prints(&o.name)))
            .collect();
        removed.sort_by(|a, b| b.1.len().cmp(&a.1.len()).then(a.0.name.cmp(&b.0.name)));
        let mut out = std::collections::BTreeMap::new();
        for (ob, prints) in removed {
            let oloc = StorageLocation::of(&ob.backend);
            let best = added
                .iter()
                .filter(|b| {
                    !out.values().any(|n: &String| n == &b.name)
                        && StorageLocation::of(&b.backend) == oloc
                })
                .min_by_key(|b| {
                    let np = self.site_prints(&b.name);
                    (!lost_ids(&prints, &np).is_empty(), np.len(), b.name.clone())
                });
            if let Some(b) = best {
                out.insert(ob.name.to_string(), b.name.to_string());
            }
        }
        out
    }

    /// The configured buckets whose static home is backend `name`.
    fn buckets_homed_on(&self, name: &str) -> Vec<String> {
        self.buckets
            .keys()
            .filter(|b| !b.starts_with(crate::maintenance::migrate::TRANSIENT_PREFIX))
            .filter(|b| self.storage_key_of(b).backend.as_deref() == Some(name))
            .cloned()
            .collect()
    }

    /// Pure: whether pinning `bucket` to `backend` (its holder) yields only
    /// rows that the pinning surface may confirm itself ([`StorageRow::confirms_own_pin`]).
    pub fn pin_confirms_itself(&self, bucket: &str, backend: &str) -> bool {
        let mut pinned = self.clone();
        pinned
            .buckets
            .entry(bucket.to_string())
            .or_default()
            .backend = Some(backend.to_string());
        let own = encode_token(&format!("bucket:{bucket}"));
        pinned
            .storage_changes(self)
            .iter()
            .all(|r| r.token == own && r.confirms_own_pin())
    }

    /// THE judge: every row of `old → self` that may change where the router
    /// serves a bucket's existing objects. Pure; see the module doc.
    pub fn storage_changes(&self, old: &Config) -> Vec<StorageRow> {
        let mut rows = Vec::new();
        rows.extend(self.bucket_rows(old));
        rows.extend(self.backend_rows(old));
        rows.extend(self.default_route_row(old));
        let public = crate::bucket_policy::PublicPrefixSnapshot::from_config(&self.buckets);
        for row in &mut rows {
            row.public_buckets = row
                .buckets
                .iter()
                .filter(|b| {
                    !public
                        .public_prefixes_for_bucket(&b.to_ascii_lowercase())
                        .is_empty()
                })
                .cloned()
                .collect();
        }
        rows
    }

    fn bucket_rows(&self, old: &Config) -> Vec<StorageRow> {
        use crate::maintenance::migrate::TRANSIENT_PREFIX;
        let old_default = old.default_backend_name();
        let old_has_other = old.backends.iter().any(|b| b.name != old_default);
        let names: std::collections::BTreeSet<&String> =
            old.buckets.keys().chain(self.buckets.keys()).collect();
        let mut rows = Vec::new();
        for name in names {
            if name.starts_with(TRANSIENT_PREFIX) {
                continue;
            }
            let (op, np) = (old.buckets.get(name), self.buckets.get(name));
            let route = |p: Option<&crate::bucket_policy::BucketPolicyConfig>| {
                p.map(|p| (p.backend.clone(), p.alias.clone()))
            };
            if route(op) == route(np) {
                continue;
            }
            let routed = |p: Option<&crate::bucket_policy::BucketPolicyConfig>| {
                p.is_some_and(|p| p.backend.is_some())
            };
            // Unrouted in both: the default route owns a home change.
            if !routed(op) && !routed(np) {
                continue;
            }
            let (ob, oloc, oreal) = old.static_home(name);
            let (nb, nloc, nreal) = self.static_home(name);
            // Unpinned: the router probes the default backend first, so a bucket there stays served.
            let first_probe = || self.location_of(&self.default_backend_name());
            let nloc = if nb.is_none() { first_probe() } else { nloc };
            let same_home = oloc.is_some() && oloc == nloc && oreal == nreal;
            // B1: an unrouted bucket may live on any backend of the old config.
            let gains_route = !routed(op) && routed(np) && old_has_other;
            // The keys that read the old storage must reach the new one; the key gates judge its own block.
            let lost = match old.bucket_storage(name) {
                Some((b, r)) => lost_ids(
                    &old.storage_prints(&b, &r, Some(name.as_str())),
                    &self.bucket_prints_after(old, name),
                ),
                None => Vec::new(),
            };
            if same_home && !gains_route && lost.is_empty() {
                continue;
            }
            let describe = |backend: &Option<String>, real: &str| match backend {
                None => "unrouted, served by the backend that holds it".to_string(),
                Some(b) if real == name.as_str() => format!("backend '{b}'"),
                Some(b) => format!("bucket '{real}' on backend '{b}'"),
            };
            let before = match (routed(op), &ob) {
                (false, Some(b)) => {
                    format!("unrouted, served by the backend that holds it (default '{b}')")
                }
                _ => describe(&ob, &oreal),
            };
            let mut row = StorageRow::new(
                StorageRowClass::Bucket,
                format!("bucket '{name}'"),
                format!("bucket:{name}"),
                before,
                describe(&nb, &nreal),
            );
            row.cover_buckets(vec![name.clone()]);
            row.same_storage = same_home && !lost.is_empty();
            row.unreadable_key_ids = lost;
            row.aliased = nreal != name.as_str() || oreal != name.as_str();
            // n1: a new route + alias hides an unrouted bucket of the real name.
            if nreal != name.as_str() && routed(np) && !self.buckets.contains_key(&nreal) {
                let on = nb.as_deref().unwrap_or_default();
                row.covers
                    .push(format!("the unrouted bucket '{nreal}' on '{on}'"));
            }
            // n1, the other way: a dropped alias route shows that bucket again.
            if oreal != name.as_str()
                && (oreal.as_str(), ob.as_deref()) != (nreal.as_str(), nb.as_deref())
                && routed(op)
                && !old.buckets.contains_key(&oreal)
                && !self.buckets.contains_key(&oreal)
            {
                let on = ob.as_deref().unwrap_or_default();
                row.covers
                    .push(format!("the unrouted bucket '{oreal}' on '{on}'"));
            }
            rows.push(row);
        }
        rows
    }

    fn backend_rows(&self, old: &Config) -> Vec<StorageRow> {
        let mut rows = Vec::new();
        let new_names: std::collections::BTreeSet<&str> =
            self.backends.iter().map(|b| b.name.as_str()).collect();
        let old_names: std::collections::BTreeSet<&str> =
            old.backends.iter().map(|b| b.name.as_str()).collect();
        let partners = self.rename_partners(old);
        let mut renamed_from: Vec<(&str, &str)> = Vec::new();
        for ob in &old.backends {
            let oloc = StorageLocation::of(&ob.backend);
            let (after, unreadable) = match self.backends.iter().find(|b| b.name == ob.name) {
                Some(nb) => {
                    let nloc = StorageLocation::of(&nb.backend);
                    if nloc == oloc {
                        continue;
                    }
                    let after = if nloc.place != oloc.place {
                        format!("now points to another place ({})", nloc.place)
                    } else {
                        "now uses another access key id".to_string()
                    };
                    (after, Vec::new())
                }
                None => {
                    let old_prints = old.site_prints(&ob.name);
                    let renamed = partners
                        .get(ob.name.as_str())
                        .and_then(|n| self.backends.iter().find(|b| &b.name == n));
                    match renamed {
                        Some(nb) => {
                            renamed_from.push((nb.name.as_str(), ob.name.as_str()));
                            (
                                format!("is renamed to '{}'", nb.name),
                                lost_ids(&old_prints, &self.site_prints(&nb.name)),
                            )
                        }
                        None => ("is removed".to_string(), lost_ids(&old_prints, &Vec::new())),
                    }
                }
            };
            let before = match oloc.access_key_id {
                Some(_) if after.contains("access key") => {
                    format!("{}, old access key id", oloc.place)
                }
                _ => oloc.place.clone(),
            };
            let mut row = StorageRow::new(
                StorageRowClass::Backend,
                format!("backend '{}'", ob.name),
                format!("backend:{}", ob.name),
                before,
                after,
            );
            row.unreadable_key_ids = unreadable;
            row.cover_buckets(old.buckets_homed_on(&ob.name));
            row.covers.push(EVERY_UNROUTED_THERE.to_string());
            rows.push(row);
        }
        // Gap 1: an added backend that sorts before a kept non-default one
        // is asked first by the router's round for an unrouted bucket.
        let old_default = old.default_backend_name();
        let new_default = self.default_backend_name();
        for nb in &self.backends {
            if old_names.contains(nb.name.as_str()) || nb.name == new_default {
                continue;
            }
            // A rename shadows only a backend it did not sort before already.
            let was = renamed_from
                .iter()
                .find(|(n, _)| *n == nb.name)
                .map(|(_, o)| *o);
            let shadows = old.backends.iter().any(|m| {
                m.name != old_default
                    && new_names.contains(m.name.as_str())
                    && nb.name < m.name
                    && was.is_none_or(|o| o > m.name.as_str())
            });
            if !shadows {
                continue;
            }
            let mut row = StorageRow::new(
                StorageRowClass::Backend,
                format!("backend '{}'", nb.name),
                format!("backend:{}", nb.name),
                "not configured".to_string(),
                format!("is added ({})", StorageLocation::of(&nb.backend).place),
            );
            row.shadows = true;
            row.covers.push(
                "every unrouted bucket of the same name on a backend that sorts after it, named \
                 or not"
                    .to_string(),
            );
            rows.push(row);
        }
        rows
    }

    fn default_route_row(&self, old: &Config) -> Option<StorageRow> {
        let (od, nd) = (old.default_backend_name(), self.default_backend_name());
        if od == nd {
            return None;
        }
        // A default that is only renamed points to the same storage and keeps its keys.
        let (ol, nl) = (old.location_of(&od), self.location_of(&nd));
        let same = ol.is_some() && ol == nl;
        let lost = lost_ids(&old.site_prints(&od), &self.site_prints(&nd));
        if same && lost.is_empty() {
            return None;
        }
        let mut row = StorageRow::new(
            StorageRowClass::DefaultRoute,
            "the default backend".to_string(),
            DEFAULT_ROUTE_SUBJECT.to_string(),
            format!("'{od}'"),
            format!("'{nd}'"),
        );
        let unrouted: Vec<String> = old
            .buckets
            .iter()
            .filter(|(b, p)| {
                p.backend.is_none() && !b.starts_with(crate::maintenance::migrate::TRANSIENT_PREFIX)
            })
            .map(|(b, _)| b.clone())
            .collect();
        row.cover_buckets(unrouted);
        row.covers.push(EVERY_UNROUTED_DEFAULT.to_string());
        row.same_storage = same;
        row.unreadable_key_ids = lost;
        Some(row)
    }
}

/// The storage part of a refusal body: every row, and the digest that `all@` confirms.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct StorageRefusal {
    pub storage_changes: Vec<StorageRow>,
    pub storage_confirm_all: String,
}

impl StorageRefusal {
    /// The display texts of every row (the env scrub); never the token.
    pub fn texts_mut(&mut self) -> impl Iterator<Item = &mut String> {
        self.storage_changes.iter_mut().flat_map(|r| {
            [&mut r.subject, &mut r.before, &mut r.after]
                .into_iter()
                .chain(r.covers.iter_mut())
        })
    }
}

fn held_prints(keys: SiteKeys) -> Prints {
    keys.held()
        .into_iter()
        .map(|(id, print, _)| (print, id))
        .collect()
}

/// Pure: the configured buckets that any row covers (the notes rule).
pub fn buckets_in_rows(rows: &[StorageRow]) -> Vec<String> {
    let mut out: Vec<String> = rows.iter().flat_map(|r| r.buckets.clone()).collect();
    out.sort();
    out.dedup();
    out
}

/// Pure: mark each downgrade whose subject a row also covers.
pub fn mark_served_elsewhere(downgrades: &mut [EncryptionDowngrade], rows: &[StorageRow]) {
    for d in downgrades {
        d.served_elsewhere = rows.iter().any(|r| {
            r.token == d.token
                || (d.kind == DowngradeKind::Bucket
                    && d.name.as_ref().is_some_and(|n| r.buckets.contains(n)))
        });
    }
}

#[cfg(test)]
#[path = "storage_changes_tests.rs"]
mod tests;
