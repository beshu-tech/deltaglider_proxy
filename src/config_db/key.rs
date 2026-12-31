// SPDX-License-Identifier: BUSL-1.1

//! The SQLCipher key for the config DB.
//!
//! The key is independent of the bootstrap password: the bcrypt hash only
//! verifies admin logins. Source, in order:
//!
//! 1. `DGP_CONFIG_DB_KEY` (required, and identical on every node, when a
//!    config sync bucket is set);
//! 2. the key file `<db>.key` next to the DB (mode 0600), generated on the
//!    first boot.
//!
//! `DGP_CONFIG_DB_KEY_PREVIOUS` (rotation) and a key file that an env key
//! replaces are FALLBACK keys: a DB that opens only with a fallback is
//! re-encrypted with the primary key on boot (see `super::ConfigDb::open_with_keys`).

use std::path::{Path, PathBuf};
use zeroize::Zeroizing;

/// The env var that sets the config DB key.
pub const CONFIG_DB_KEY_ENV: &str = "DGP_CONFIG_DB_KEY";

/// The key before a rotation: a DB (or synced copy) that opens only with it
/// is re-encrypted with the current key. Remove it once every node and the
/// synced copy use the new key.
pub const PREVIOUS_CONFIG_DB_KEY_ENV: &str = "DGP_CONFIG_DB_KEY_PREVIOUS";

/// Minimum length of a `DGP_CONFIG_DB_KEY` value. `openssl rand -hex 32`
/// gives 64 characters.
pub const MIN_CONFIG_DB_KEY_LEN: usize = 32;

/// Where the primary key comes from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DbKeySource {
    Env,
    /// An existing key file.
    File(PathBuf),
    /// A key file that this boot generated.
    Generated(PathBuf),
}

impl DbKeySource {
    pub fn describe(&self) -> String {
        match self {
            DbKeySource::Env => CONFIG_DB_KEY_ENV.to_string(),
            DbKeySource::File(p) => format!("key file {}", p.display()),
            DbKeySource::Generated(p) => format!("new key file {}", p.display()),
        }
    }
}

/// Why a fallback key is on the list (for log lines; never the key itself).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FallbackKind {
    /// `DGP_CONFIG_DB_KEY_PREVIOUS`, the key before a rotation.
    PreviousKey,
    /// The key file, when `DGP_CONFIG_DB_KEY` replaces it.
    KeyFile,
    /// The key that the recovery wizard staged in `<db>.recovery-key`.
    RecoveryKey,
}

impl FallbackKind {
    pub fn describe(self) -> &'static str {
        match self {
            FallbackKind::PreviousKey => "DGP_CONFIG_DB_KEY_PREVIOUS",
            FallbackKind::KeyFile => "the key file",
            FallbackKind::RecoveryKey => "the key staged by the recovery wizard",
        }
    }
}

/// A secret string whose `Debug` never shows the value and whose memory is
/// wiped on drop.
#[derive(Clone)]
pub struct DbSecret(Zeroizing<String>);

impl DbSecret {
    pub fn new(s: impl Into<String>) -> Self {
        Self(Zeroizing::new(s.into()))
    }
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Debug for DbSecret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("DbSecret(<redacted>)")
    }
}

impl PartialEq for DbSecret {
    fn eq(&self, other: &Self) -> bool {
        *self.0 == *other.0
    }
}

/// The primary key plus the fallback keys that a boot may migrate from.
#[derive(Debug, Clone)]
pub struct ConfigDbKeys {
    pub primary: DbSecret,
    pub source: DbKeySource,
    pub fallbacks: Vec<(FallbackKind, DbSecret)>,
}

impl ConfigDbKeys {
    /// Keys with no fallback (tests, and callers that hold a migrated DB).
    pub fn primary_only(key: &str) -> Self {
        Self {
            primary: DbSecret::new(key),
            source: DbKeySource::Env,
            fallbacks: Vec::new(),
        }
    }

    /// The keys that may open a copy downloaded from the sync bucket: the
    /// primary key and `DGP_CONFIG_DB_KEY_PREVIOUS`. The key file is per node
    /// and never keys a shared copy.
    pub fn for_synced_copy(&self) -> Self {
        let fallbacks = self
            .fallbacks
            .iter()
            .filter(|(kind, _)| matches!(kind, FallbackKind::PreviousKey))
            .cloned()
            .collect();
        Self {
            primary: self.primary.clone(),
            source: self.source.clone(),
            fallbacks,
        }
    }

    /// Add a fallback key. An empty key, or one equal to a key already on
    /// the list, is skipped.
    pub fn with_fallback(mut self, kind: FallbackKind, key: &str) -> Self {
        let dup =
            key == self.primary.expose() || self.fallbacks.iter().any(|(_, k)| k.expose() == key);
        if !key.is_empty() && !dup {
            self.fallbacks.push((kind, DbSecret::new(key)));
        }
        self
    }
}

/// The label of the config-version MAC (`api/admin/config/version.rs`). It is
/// the one DB-key derivation that is an HMAC, not an HKDF.
pub const VERSION_KEY_LABEL: &[u8] = b"deltaglider config version key v1";

/// The purposes that a subkey of the config DB key serves. Each has its own
/// label, so one DB key never gives one key for two purposes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Subkey {
    /// The AES key of the sealed list tokens.
    ListToken,
    /// The MAC key of the encryption witness manifest.
    WitnessMac,
}

impl Subkey {
    /// Every subkey, for the guard on the labels.
    pub const ALL: [Subkey; 2] = [Subkey::ListToken, Subkey::WitnessMac];

    /// The HKDF `info` label.
    pub const fn label(self) -> &'static [u8] {
        match self {
            Subkey::ListToken => b"dgp-list-token-v1",
            Subkey::WitnessMac => b"dgp-witness-mac-v1",
        }
    }
}

/// Pure: HKDF-SHA256 (RFC 5869) with 32 bytes of output. An empty `salt` is
/// a string of zeros, as the RFC says.
fn hkdf_sha256_32(salt: &[u8], ikm: &[u8], info: &[u8]) -> [u8; 32] {
    use hmac::{Hmac, KeyInit, Mac};
    use sha2::Sha256;
    let zeros = [0u8; 32];
    let salt = if salt.is_empty() { &zeros[..] } else { salt };
    let mut extract =
        <Hmac<Sha256> as KeyInit>::new_from_slice(salt).expect("HMAC takes a key of any size");
    extract.update(ikm);
    let prk = extract.finalize().into_bytes();
    let mut expand =
        <Hmac<Sha256> as KeyInit>::new_from_slice(&prk).expect("HMAC takes a key of any size");
    expand.update(info);
    expand.update(&[1]);
    expand.finalize().into_bytes().into()
}

/// Pure: THE derivation of a subkey from a config DB key. Never the DB key
/// itself (guard `db_key_is_derived_only_by_derive_subkey`).
pub fn derive_subkey(db_key: &str, purpose: Subkey) -> [u8; 32] {
    hkdf_sha256_32(&[], db_key.as_bytes(), purpose.label())
}

/// `<db>.key` next to the DB file.
pub fn key_file_path(db_path: &Path) -> PathBuf {
    let mut name = db_path
        .file_name()
        .map(|n| n.to_os_string())
        .unwrap_or_else(|| "deltaglider_config.db".into());
    name.push(".key");
    db_path.with_file_name(name)
}

/// Pure: validate a `DGP_CONFIG_DB_KEY` value. `Ok(None)` = unset (or blank).
pub fn classify_env_key(raw: Option<&str>) -> Result<Option<String>, String> {
    let Some(v) = raw.map(str::trim).filter(|v| !v.is_empty()) else {
        return Ok(None);
    };
    if v.chars().count() < MIN_CONFIG_DB_KEY_LEN {
        return Err(format!(
            "{CONFIG_DB_KEY_ENV} is too short: it must have at least \
             {MIN_CONFIG_DB_KEY_LEN} characters (generate one with `openssl rand -hex 32`)"
        ));
    }
    Ok(Some(v.to_string()))
}

/// Pure: a config sync bucket shares one encrypted DB between instances, so
/// every instance needs the same key — a per-node key file cannot be it.
pub fn check_sync_needs_env_key(
    sync_bucket: Option<&str>,
    env_key: Option<&str>,
) -> Result<(), String> {
    let sync = sync_bucket.is_some_and(|b| !b.trim().is_empty());
    let has_env = env_key.is_some_and(|k| !k.trim().is_empty());
    if sync && !has_env {
        return Err(format!(
            "config_sync_bucket is set, but {CONFIG_DB_KEY_ENV} is not. The synced config DB \
             is encrypted with that key, so every instance must set {CONFIG_DB_KEY_ENV} to the \
             same value (at least {MIN_CONFIG_DB_KEY_LEN} characters, for example from \
             `openssl rand -hex 32`). On the first start with it, each instance re-encrypts \
             its local config DB to the new key from the key it had (its key file)"
        ));
    }
    Ok(())
}

/// Pure: an admin apply that sets or changes `config_sync_bucket` is refused
/// without `DGP_CONFIG_DB_KEY` (the check the boot runs, see
/// [`check_sync_needs_env_key`]). An unchanged bucket is never re-checked.
pub fn check_sync_bucket_change(
    old_bucket: Option<&str>,
    new_bucket: Option<&str>,
    env_key: Option<&str>,
) -> Result<(), String> {
    if old_bucket == new_bucket {
        return Ok(());
    }
    check_sync_needs_env_key(new_bucket, env_key)
}

/// Resolve the config DB keys for `db_path`: the primary key (env, else key
/// file, else a new key file) and the fallbacks. `env` is injected for tests.
///
/// A key file that exists but is empty or unreadable is an error, never
/// replaced, when it is the primary key: a new key would make the DB
/// unreadable. When `DGP_CONFIG_DB_KEY` is set, such a file is skipped.
pub fn resolve_config_db_keys(
    db_path: &Path,
    env: impl Fn(&str) -> Option<String>,
) -> Result<ConfigDbKeys, String> {
    let key_file = key_file_path(db_path);
    let env_key = classify_env_key(env(CONFIG_DB_KEY_ENV).as_deref())?;
    let previous = env(PREVIOUS_CONFIG_DB_KEY_ENV)
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty());
    let mut keys = match env_key {
        Some(k) => {
            let mut keys = ConfigDbKeys {
                primary: DbSecret::new(k),
                source: DbKeySource::Env,
                fallbacks: Vec::new(),
            };
            // A node that moves from the key file to the env key migrates.
            // Here the file is only a fallback: an empty or unreadable one
            // (a crash between create and write) never keyed the DB, so it
            // must not block the env key. It stays on disk untouched.
            if key_file.exists() {
                match read_key_file(&key_file) {
                    Ok(file_key) => {
                        keys = keys.with_fallback(FallbackKind::KeyFile, file_key.expose())
                    }
                    Err(e) => tracing::warn!("{e}; using {CONFIG_DB_KEY_ENV} without it"),
                }
            }
            keys
        }
        None if key_file.exists() => ConfigDbKeys {
            primary: read_key_file(&key_file)?,
            source: DbKeySource::File(key_file),
            fallbacks: Vec::new(),
        },
        None => ConfigDbKeys {
            primary: generate_key_file(&key_file)?,
            source: DbKeySource::Generated(key_file),
            fallbacks: Vec::new(),
        },
    };
    // The previous key goes first: it is the most likely one after a rotation.
    if let Some(p) = previous {
        let dup = p == keys.primary.expose();
        if !dup {
            keys.fallbacks.retain(|(_, k)| k.expose() != p);
            keys.fallbacks
                .insert(0, (FallbackKind::PreviousKey, DbSecret::new(p)));
        }
    }
    Ok(keys)
}

fn read_key_file(path: &Path) -> Result<DbSecret, String> {
    let raw = Zeroizing::new(
        std::fs::read_to_string(path)
            .map_err(|e| format!("cannot read the config DB key file {}: {e}", path.display()))?,
    );
    let key = raw.trim();
    if key.is_empty() {
        return Err(format!(
            "the config DB key file {} is empty. Restore it from a backup, or remove it \
             only if the config DB may be lost",
            path.display()
        ));
    }
    repair_key_file_mode(path);
    Ok(DbSecret::new(key))
}

#[cfg(unix)]
fn repair_key_file_mode(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    if let Ok(meta) = std::fs::metadata(path) {
        if meta.permissions().mode() & 0o077 != 0 {
            match std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)) {
                Ok(()) => tracing::warn!(
                    "config DB key file {} was readable by other users; its mode is now 0600",
                    path.display()
                ),
                Err(e) => tracing::warn!(
                    "config DB key file {} is readable by other users and chmod 0600 failed: {e}",
                    path.display()
                ),
            }
        }
    }
}

#[cfg(not(unix))]
fn repair_key_file_mode(_path: &Path) {}

/// Write a new random key (32 bytes, hex) with mode 0600. `create_new` makes
/// sure that a concurrent writer never replaces a key file.
/// The file where the recovery wizard stages a key that opens `.db.bak`.
pub fn recovery_key_path(db_path: &Path) -> PathBuf {
    db_path.with_extension("db.recovery-key")
}

/// Write `key` to [`recovery_key_path`]: a new 0600 temp file in the same
/// directory, then a rename (a planted link is replaced, never followed).
pub fn stage_recovery_key(db_path: &Path, key: &str) -> std::io::Result<()> {
    use std::io::Write;
    let target = recovery_key_path(db_path);
    let dir = match target.parent() {
        Some(p) if !p.as_os_str().is_empty() => p,
        _ => Path::new("."),
    };
    // tempfile creates the file exclusively with mode 0600.
    let mut tmp = tempfile::Builder::new()
        .prefix(".dgp-recovery-key-")
        .tempfile_in(dir)?;
    tmp.write_all(key.as_bytes())?;
    tmp.as_file().sync_all()?;
    tmp.persist(&target).map_err(|e| e.error)?;
    Ok(())
}

/// The staged recovery key, when the file exists and holds one.
pub fn read_staged_recovery_key(db_path: &Path) -> Option<DbSecret> {
    let raw = Zeroizing::new(std::fs::read_to_string(recovery_key_path(db_path)).ok()?);
    let key = raw.trim();
    (!key.is_empty()).then(|| DbSecret::new(key))
}

/// Remove the staged recovery key (a missing file is fine).
pub fn remove_staged_recovery_key(db_path: &Path) -> std::io::Result<()> {
    match std::fs::remove_file(recovery_key_path(db_path)) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

fn generate_key_file(path: &Path) -> Result<DbSecret, String> {
    use rand::Rng;
    use std::io::Write;
    let mut bytes = Zeroizing::new([0u8; 32]);
    crate::security::os_rng().fill_bytes(bytes.as_mut());
    let key = DbSecret::new(hex::encode(bytes.as_ref()));
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut f = opts.open(path).map_err(|e| {
        format!(
            "cannot create the config DB key file {}: {e}",
            path.display()
        )
    })?;
    f.write_all(key.expose().as_bytes())
        .and_then(|_| f.sync_all())
        .map_err(|e| {
            format!(
                "cannot write the config DB key file {}: {e}",
                path.display()
            )
        })?;
    Ok(key)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// RFC 5869, test case 3 (empty salt, empty info): the first 32 bytes
    /// of the OKM.
    #[test]
    fn hkdf_matches_the_rfc_vector() {
        let okm = hkdf_sha256_32(&[], &[0x0b; 22], &[]);
        assert_eq!(
            hex::encode(okm),
            "8da4e775a563c18f715f802a063c5a31b8a11f5c5ee1879ec3454e5f3c738d2d"
        );
    }

    #[test]
    fn each_subkey_differs_from_the_others_and_from_the_db_key() {
        let k = "k".repeat(64);
        let a = derive_subkey(&k, Subkey::ListToken);
        let b = derive_subkey(&k, Subkey::WitnessMac);
        assert_ne!(a, b);
        assert_ne!(&a[..], &k.as_bytes()[..32]);
        assert_eq!(
            hex::encode(b),
            "02b8ad653071cc90737764d54a790d0172def8d2a5dda37fa28797c29c757913"
        );
    }

    fn no_env(_: &str) -> Option<String> {
        None
    }

    #[test]
    fn env_key_truth_table() {
        assert_eq!(classify_env_key(None), Ok(None));
        assert_eq!(classify_env_key(Some("   ")), Ok(None));
        assert!(classify_env_key(Some("short")).is_err());
        let ok = "k".repeat(MIN_CONFIG_DB_KEY_LEN);
        assert_eq!(classify_env_key(Some(&format!(" {ok} "))), Ok(Some(ok)));
    }

    #[test]
    fn sync_bucket_requires_the_env_key() {
        assert!(check_sync_needs_env_key(None, None).is_ok());
        assert!(check_sync_needs_env_key(Some(""), None).is_ok());
        assert!(check_sync_needs_env_key(None, Some("k")).is_ok());
        assert!(check_sync_needs_env_key(Some("b"), Some("k")).is_ok());
        let err = check_sync_needs_env_key(Some("b"), None).unwrap_err();
        assert!(err.contains(CONFIG_DB_KEY_ENV), "{err}");
        assert!(check_sync_needs_env_key(Some("b"), Some("  ")).is_err());
    }

    #[test]
    fn an_apply_that_enables_sync_needs_the_env_key() {
        assert!(check_sync_bucket_change(None, Some("b"), None).is_err());
        assert!(check_sync_bucket_change(Some("a"), Some("b"), None).is_err());
        assert!(check_sync_bucket_change(None, Some("b"), Some("k")).is_ok());
        // Disabling, or leaving it as it is, never needs the key.
        assert!(check_sync_bucket_change(Some("a"), None, None).is_ok());
        assert!(check_sync_bucket_change(Some("a"), Some("a"), None).is_ok());
    }

    #[test]
    fn key_file_sits_next_to_the_db() {
        assert_eq!(
            key_file_path(Path::new("/data/deltaglider_config.db")),
            PathBuf::from("/data/deltaglider_config.db.key")
        );
    }

    #[test]
    fn first_boot_generates_a_0600_key_file_and_reuses_it() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("deltaglider_config.db");
        let a = resolve_config_db_keys(&db, no_env).unwrap();
        assert!(matches!(a.source, DbKeySource::Generated(_)));
        assert_eq!(a.primary.expose().len(), 64);
        assert!(a.fallbacks.is_empty());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(key_file_path(&db))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        let b = resolve_config_db_keys(&db, no_env).unwrap();
        assert!(matches!(b.source, DbKeySource::File(_)));
        assert_eq!(
            a.primary, b.primary,
            "a second boot must reuse the key file"
        );
    }

    #[test]
    fn env_key_wins_and_keeps_the_key_file_as_fallback() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("deltaglider_config.db");
        let file = resolve_config_db_keys(&db, no_env).unwrap();
        let env_key = "e".repeat(40);
        let keys =
            resolve_config_db_keys(&db, |n| (n == CONFIG_DB_KEY_ENV).then(|| env_key.clone()))
                .unwrap();
        assert_eq!(keys.source, DbKeySource::Env);
        assert_eq!(keys.primary.expose(), env_key);
        assert_eq!(
            keys.fallbacks
                .iter()
                .map(|(k, s)| (*k, s.expose().to_string()))
                .collect::<Vec<_>>(),
            vec![(FallbackKind::KeyFile, file.primary.expose().to_string())]
        );
    }

    /// Rotation: DGP_CONFIG_DB_KEY_PREVIOUS is the first fallback, so a DB
    /// under the previous key migrates to the new one.
    #[test]
    fn previous_env_key_is_the_first_fallback() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("deltaglider_config.db");
        let new_key = "n".repeat(40);
        let old_key = "o".repeat(40);
        let keys = resolve_config_db_keys(&db, |n| match n {
            CONFIG_DB_KEY_ENV => Some(new_key.clone()),
            PREVIOUS_CONFIG_DB_KEY_ENV => Some(old_key.clone()),
            _ => None,
        })
        .unwrap();
        assert_eq!(keys.primary.expose(), new_key);
        assert_eq!(keys.fallbacks[0].0, FallbackKind::PreviousKey);
        assert_eq!(keys.fallbacks[0].1.expose(), old_key);
        assert_eq!(keys.fallbacks.len(), 1);
        // Blank = unset; equal to the primary = no fallback.
        let keys = resolve_config_db_keys(&db, |n| match n {
            CONFIG_DB_KEY_ENV | PREVIOUS_CONFIG_DB_KEY_ENV => Some(new_key.clone()),
            _ => None,
        })
        .unwrap();
        assert!(keys.fallbacks.is_empty());
    }

    #[test]
    fn env_key_writes_no_key_file() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("deltaglider_config.db");
        let env_key = "e".repeat(40);
        resolve_config_db_keys(&db, |_| Some(env_key.clone())).unwrap();
        assert!(!key_file_path(&db).exists());
    }

    #[test]
    fn empty_key_file_is_an_error_not_a_new_key() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("deltaglider_config.db");
        std::fs::write(key_file_path(&db), "  \n").unwrap();
        let err = resolve_config_db_keys(&db, no_env).unwrap_err();
        assert!(err.contains("is empty"), "{err}");
        assert_eq!(std::fs::read_to_string(key_file_path(&db)).unwrap(), "  \n");
    }

    #[test]
    fn short_env_key_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("deltaglider_config.db");
        let err = resolve_config_db_keys(&db, |_| Some("short".into())).unwrap_err();
        assert!(err.contains(CONFIG_DB_KEY_ENV), "{err}");
    }

    #[test]
    fn debug_never_shows_the_key() {
        let keys = ConfigDbKeys::primary_only("super-secret-value");
        assert!(!format!("{keys:?}").contains("super-secret-value"));
    }

    #[test]
    fn a_synced_copy_opens_only_with_the_key_and_the_previous_key() {
        let keys = ConfigDbKeys::primary_only("primary")
            .with_fallback(FallbackKind::PreviousKey, "previous")
            .with_fallback(FallbackKind::KeyFile, "file");
        let kinds = |k: ConfigDbKeys| k.fallbacks.iter().map(|(k, _)| *k).collect::<Vec<_>>();
        assert_eq!(
            kinds(keys.for_synced_copy()),
            vec![FallbackKind::PreviousKey]
        );
        assert_eq!(keys.for_synced_copy().primary.expose(), "primary");
    }

    #[test]
    fn fallback_dedup() {
        let k = ConfigDbKeys::primary_only("a")
            .with_fallback(FallbackKind::KeyFile, "a")
            .with_fallback(FallbackKind::PreviousKey, "")
            .with_fallback(FallbackKind::PreviousKey, "b")
            .with_fallback(FallbackKind::KeyFile, "b");
        assert_eq!(k.fallbacks.len(), 1);
    }
}

#[cfg(test)]
mod fallback_key_file_tests {
    use super::*;

    /// A crash between `create_new` and the write leaves an empty key file.
    /// With `DGP_CONFIG_DB_KEY` set, the file is only a fallback (the DB was
    /// never under it), yet the boot refuses to start.
    #[test]
    fn an_empty_fallback_key_file_does_not_block_the_env_key() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("deltaglider_config.db");
        std::fs::write(key_file_path(&db), "").unwrap();
        let env_key = "e".repeat(MIN_CONFIG_DB_KEY_LEN + 8);
        let keys =
            resolve_config_db_keys(&db, |n| (n == CONFIG_DB_KEY_ENV).then(|| env_key.clone()));
        assert!(keys.is_ok(), "boot refused: {:?}", keys.err());
    }
}
