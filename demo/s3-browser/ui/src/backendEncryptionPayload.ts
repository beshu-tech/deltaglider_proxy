/**
 * Pure storage-section PUT payload builder for per-backend encryption
 * changes (extracted from BackendsPanel.handleEncryptionApply).
 *
 * Lives in its own React/antd-free module so the unit test can import it
 * and assert the wire body exactly: the composed body is what the admin
 * API receives.
 *
 * The body is `{ backends: [...] }`. A section PUT replaces the
 * `backends` array as a whole, so the list is the storage section's
 * OWN list (from its GET), every entry copied as-is, and only the
 * target's `encryption` swapped. A list rebuilt from the summary
 *     `BackendInfo` dropped every field it does not carry (`allow_local`,
 *     the siblings' `encryption`), and the server applied that loss.
 */

/** Mirror of `BackendEncryptionPatch` in BackendEncryptionEditor, kept
 *  React-free here so this module has no component imports. */
export interface EncryptionPatch {
  mode: string;
  key?: string;
  key_id?: string | null;
  kms_key_id?: string;
  bucket_key_enabled?: boolean;
  legacy_key?: string | null;
  legacy_key_id?: string | null;
  opaque_etag?: boolean;
}

/** The part of the storage section GET body this builder reads. Each
 *  entry is passed through untouched, so its fields are opaque here. */
export interface StorageSectionBackends {
  backends?: Array<Record<string, unknown>>;
}

const PROXY_ONLY_FIELDS = ['opaque_etag', 'previous_locations'] as const;

/** Translate the per-mode patch into the wire `encryption` block.
 *
 *  Starts from the entry's own proxy-only fields when staying in proxy AES
 *  (so a key rotation keeps `opaque_etag`/`previous_locations`), and drops
 *  them when leaving proxy mode. null-clears pass through; absent fields rely
 *  on the server's three-state preservation to keep the previous value. */
function encryptionBody(
  patch: EncryptionPatch,
  current?: Record<string, unknown>,
): Record<string, unknown> {
  const encBody: Record<string, unknown> = {};
  if (patch.mode === 'aes256-gcm-proxy' && current && current.mode === 'aes256-gcm-proxy') {
    for (const k of PROXY_ONLY_FIELDS) {
      if (current[k] !== undefined) encBody[k] = current[k];
    }
  }
  encBody.mode = patch.mode;
  if (patch.key !== undefined) encBody.key = patch.key;
  if (patch.key_id !== undefined) encBody.key_id = patch.key_id;
  if (patch.kms_key_id !== undefined) encBody.kms_key_id = patch.kms_key_id;
  if (patch.bucket_key_enabled !== undefined) encBody.bucket_key_enabled = patch.bucket_key_enabled;
  if (patch.legacy_key !== undefined) encBody.legacy_key = patch.legacy_key;
  if (patch.legacy_key_id !== undefined) encBody.legacy_key_id = patch.legacy_key_id;
  if (patch.mode === 'aes256-gcm-proxy' && patch.opaque_etag !== undefined) {
    if (patch.opaque_etag) encBody.opaque_etag = true;
    else delete encBody.opaque_etag;
  }
  return encBody;
}

/**
 * Build the `storage` section-PUT payload for an encryption change on
 * `backendName`, from the current storage section (its GET body).
 * Throws when a named target is not in the section (a stale page).
 */
export function buildEncryptionSectionBody(
  backendName: string,
  patch: EncryptionPatch,
  storage: StorageSectionBackends,
): Record<string, unknown> {
  return withBackendEncryption(backendName, storage, (current) => encryptionBody(patch, current));
}

/** The server writes no `backends` list only for its built-in default:
 *  one filesystem backend `default` at `./data` (`Config::default_backends`). */
const BUILT_IN_BACKENDS: ReadonlyArray<Record<string, unknown>> = [
  { name: 'default', type: 'filesystem', path: './data' },
];

/**
 * The storage-section body that changes one backend's encryption block:
 * the section's own `backends` list, every entry as-is, with the target's
 * `encryption` replaced by `encryption(entry)`. Throws when the target is
 * not in the section (a stale page).
 */
function withBackendEncryption(
  backendName: string,
  storage: StorageSectionBackends,
  encryption: (current: Record<string, unknown> | undefined) => Record<string, unknown>,
): Record<string, unknown> {
  const list = storage.backends?.length ? storage.backends : BUILT_IN_BACKENDS;
  if (!list.some((b) => b.name === backendName)) {
    throw new Error(`Backend "${backendName}" is not in the storage configuration. Reload the page.`);
  }
  return {
    backends: list.map((b) =>
      b.name === backendName
        ? { ...b, encryption: encryption(b.encryption as Record<string, unknown> | undefined) }
        : b,
    ),
  };
}

/**
 * The patch for a new proxy-AES key. On a backend that already runs
 * proxy-AES this is a rotation: the UI never sees the current key (GET
 * redacts it), so it names the key it retires by id (`legacy_key_id`)
 * and the server moves that key into the legacy slot. `key_id: null`
 * drops an explicit id, so the new key gets its own derived id; an id
 * shared by both keys would make old objects decrypt with the new key.
 */
export function aesKeyPatch(
  key: string,
  current: { mode: string; key_id?: string },
): EncryptionPatch & { mode: 'aes256-gcm-proxy' } {
  if (current.mode === 'aes256-gcm-proxy' && current.key_id) {
    return { mode: 'aes256-gcm-proxy', key, key_id: null, legacy_key_id: current.key_id };
  }
  // A backend that starts to encrypt with objects in its buckets: the
  // server opens their conversion windows and starts the re-encrypt jobs.
  return { mode: 'aes256-gcm-proxy', key };
}

/**
 * The `storage` section-PUT payload that drops a backend's decrypt-only
 * legacy key (`legacy_key: null`, `legacy_key_id: null`). Nothing else of
 * the encryption block changes: the entry keeps its own block (mode,
 * `key_id`, KMS id) and only the two fields are nulled. An absent `key` keeps the current key.
 */
export function buildClearLegacySectionBody(
  backendName: string,
  storage: StorageSectionBackends,
): Record<string, unknown> {
  return buildEncryptionFieldsSectionBody(backendName, { legacy_key: null, legacy_key_id: null }, storage);
}

/** Toggle `opaque_etag` on a backend's proxy-AES encryption block without
 *  touching its keys or other fields. */
export function buildOpaqueEtagSectionBody(
  backendName: string,
  opaqueEtag: boolean,
  storage: StorageSectionBackends,
): Record<string, unknown> {
  return withBackendEncryption(backendName, storage, (current) => {
    const next = { ...(current ?? {}) };
    if (opaqueEtag) next.opaque_etag = true;
    else delete next.opaque_etag;
    return next;
  });
}

/** Change only `fields` of a backend's encryption block: the entry's own
 *  block with `fields` set. */
function buildEncryptionFieldsSectionBody(
  backendName: string,
  fields: Record<string, unknown>,
  storage: StorageSectionBackends,
): Record<string, unknown> {
  return withBackendEncryption(backendName, storage, (current) => ({
    ...(current ?? {}),
    ...fields,
  }));
}

/**
 * The env var that supplies a backend's proxy-AES key, as
 * `backend_encryption_env_names` in src/config/mod.rs names it.
 */
export function encryptionKeyEnvVar(backendName: string): string {
  if (backendName === 'default') return 'DGP_ENCRYPTION_KEY';
  const suffix = backendName.replace(/[-.]/g, '_').toUpperCase();
  return `DGP_BACKEND_${suffix}_ENCRYPTION_KEY`;
}
