// Pure logic of Settings › Backends (src/next/BackendsPage.tsx): words, states and the one connection write body.
import type { BackendCapabilityVerdict, BackendEncryptionSummary, BackendHealthEntry, BackendInfo } from '../adminApi';
import { backendKind } from '../backendSummary';
import type { StatusTone } from '../kit/Status';
import { quantity } from '../utils';

/** The reachability of a backend from the server's last probe; no probe = not known. */
export function reachability(health: BackendHealthEntry | undefined): { tone: StatusTone; label: string } {
  if (!health) return { tone: 'neutral', label: 'Not checked' };
  switch (health.status) {
    case 'healthy':
      return { tone: 'ok', label: 'Reachable' };
    case 'erroring':
      return { tone: 'warn', label: 'Erroring' };
    case 'auth-rejected':
      return { tone: 'bad', label: 'Credentials rejected' };
    case 'unreachable':
      return { tone: 'bad', label: 'Unreachable' };
  }
}

/** The verdict gates requests (the server's `HealthVerdict::is_gating`): unreachable or credentials rejected. Pure. */
export function isGating(health: BackendHealthEntry | undefined): boolean {
  return health?.status === 'unreachable' || health?.status === 'auth-rejected';
}

/** How new writes on the backend are encrypted, in sentence case. */
export function encryptionWords(enc: BackendEncryptionSummary): string {
  switch (enc.mode) {
    case 'none':
      return 'Not encrypted';
    case 'aes256-gcm-proxy':
      return enc.has_key ? 'Encrypted with a proxy key' : 'Proxy key missing';
    case 'sse-kms':
      return 'Encrypted with AWS KMS';
    case 'sse-s3':
      return 'Encrypted by S3 (SSE-S3)';
  }
}

function bucketCountWords(n: number): string {
  return n === 0 ? 'no buckets' : n === 1 ? '1 bucket' : `${n} buckets`;
}

/**
 * The quiet line under a backend's name: default · type · buckets ·
 * encryption. `buckets` is null while the count is not known: it is left out.
 */
export function backendSubtitle(
  b: Pick<BackendInfo, 'backend_type' | 'endpoint' | 'encryption'>,
  buckets: number | null,
  isDefault: boolean,
  ownEncryption = 0,
): string {
  const enc = encryptionWords(b.encryption);
  // A bucket with its own setting can be encrypted on a backend that is not: say so.
  const own = ownEncryption > 0 ? `${quantity(ownEncryption, 'bucket has', 'buckets have')} own encryption` : null;
  return [isDefault ? 'Default' : null, backendKind(b), buckets === null ? null : bucketCountWords(buckets), `${enc.charAt(0).toLowerCase()}${enc.slice(1)}`, own]
    .filter((p) => p !== null)
    .join(' · ');
}

/** The buckets that the server resolves to each backend (routes, aliases, the default). */
export function bucketsByBackend(origins: ReadonlyArray<{ name: string; backend_name?: string | null }>): Record<string, string[]> {
  const out: Record<string, string[]> = {};
  for (const o of origins) {
    if (o.backend_name) (out[o.backend_name] ??= []).push(o.name);
  }
  return out;
}

/** A list of names that stays short: "a, b, c and 2 more". */
export function nameList(names: string[], max = 3): string {
  if (names.length <= max) return names.join(', ');
  return `${names.slice(0, max).join(', ')} and ${names.length - max} more`;
}

/**
 * Why a backend cannot be removed now, or null when it can. The server
 * refuses the default backend and a backend that buckets route to.
 */
export function removeBlockedReason(opts: { isDefault: boolean; buckets: number; backends: number }): string | null {
  if (opts.backends <= 1) return 'The proxy needs at least one backend';
  if (opts.isDefault) return 'This is the default backend. Make a different backend the default before you remove this one';
  if (opts.buckets > 0) {
    const n = opts.buckets === 1 ? '1 bucket is' : `${opts.buckets} buckets are`;
    return `${n} stored here. Move them to a different backend before you remove this one`;
  }
  return null;
}

/** The atomic-writes verdict in words, or null when the server did not judge it. */
export function atomicWritesWords(c: BackendCapabilityVerdict | undefined): { tone: StatusTone; label: string } | null {
  if (!c) return null;
  if (c.verdict === 'cas-verified') return { tone: 'ok', label: c.via === 'probe' ? 'Supported, verified by a probe' : 'Supported (local filesystem)' };
  if (c.verdict === 'non-cas') return { tone: 'warn', label: 'Not supported' };
  return { tone: 'neutral', label: 'Not verified' };
}

/** The fields of an S3 connection that change together. */
export interface S3Connection {
  endpoint: string;
  region: string;
  forcePathStyle: boolean;
  accessKeyId: string;
  secretAccessKey: string;
}

/** The connection fields of a backend, for the Edit Connection dialog (the secret is never returned). */
export function connectionOf(b: Pick<BackendInfo, 'endpoint' | 'region' | 'force_path_style' | 'access_key_id'>): S3Connection {
  return {
    endpoint: b.endpoint ?? '',
    region: b.region ?? '',
    forcePathStyle: b.force_path_style ?? true,
    accessKeyId: b.access_key_id ?? '',
    secretAccessKey: '',
  };
}

/**
 * What blocks a connection save, field by field (empty = it can be sent).
 * An empty secret keeps the stored one, which belongs to the stored key id:
 * a new key id needs its own secret.
 */
export function connectionErrors(c: S3Connection, storedKeyId: string): Partial<Record<keyof S3Connection, string>> {
  const out: Partial<Record<keyof S3Connection, string>> = {};
  if (c.endpoint.trim() && !/^https?:\/\/\S+$/.test(c.endpoint.trim())) out.endpoint = 'Enter a URL that starts with https:// or http://';
  if (!c.region.trim()) out.region = 'Enter a region';
  if (!c.accessKeyId.trim()) out.accessKeyId = 'Enter the access key ID';
  else if (!c.secretAccessKey && c.accessKeyId.trim() !== storedKeyId) out.secretAccessKey = 'A new access key ID needs its secret access key';
  return out;
}

/**
 * The storage-section PUT body that changes one S3 backend's connection.
 * The section PUT replaces the `backends` list as a whole, so the body is
 * the section's own list (from its GET) with every entry as it is and only
 * the target's connection fields set. An empty secret is left out: the
 * server keeps the stored secret of an unchanged key id. Throws when the
 * target is not in the section or is not S3 (a stale page).
 */
export function connectionSectionBody(
  name: string,
  storage: { backends?: Array<Record<string, unknown>> },
  c: S3Connection,
): { backends: Array<Record<string, unknown>> } {
  const list = storage.backends ?? [];
  const entry = list.find((b) => b.name === name);
  if (!entry) throw new Error(`Backend "${name}" is not in the storage configuration. Reload the page.`);
  if (entry.type !== 's3') throw new Error(`Backend "${name}" is not an S3 backend.`);
  const next: Record<string, unknown> = {
    ...entry,
    endpoint: c.endpoint.trim() || null,
    region: c.region.trim(),
    force_path_style: c.forcePathStyle,
    access_key_id: c.accessKeyId.trim(),
  };
  delete next.secret_access_key;
  if (c.secretAccessKey) next.secret_access_key = c.secretAccessKey;
  return { backends: list.map((b) => (b === entry ? next : b)) };
}

/** A new backend's name: the server's rules are the reference; this catches the obvious. */
export function backendNameError(name: string, existing: string[]): string | undefined {
  const n = name.trim();
  if (!n) return 'Enter a name';
  if (!/^[A-Za-z0-9][A-Za-z0-9._-]*$/.test(n)) return 'Use letters, digits, dots, hyphens and underscores';
  if (existing.includes(n)) return `A backend named “${n}” exists`;
  return undefined;
}
