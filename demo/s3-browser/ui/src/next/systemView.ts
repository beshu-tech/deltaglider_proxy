// The pure logic of Settings › System on the new interface: what each card says and what each form sends. No React.
import type { AdminStorageStatus } from '../adminApi';
import { CUSTOM_LOG_LEVEL, LOG_LEVEL_PRESETS, logLevelRadio } from '../components/admin/logLevelPresets';
import { limitSourceWords, type DerivedLimits } from '../derivedLimits';
import { envOverrideHelp, type EnvOverride } from '../envOverrides';
import type { StatusTone } from '../kit/Status';
import { limitSizeError } from '../limitSize';
import { sizeWords, storageCardCopy, type StorageTone } from '../storageStatusView';
import { syncProblem, type SyncStatus } from '../syncStatus';
import { v } from '../validation';

const GIB = 1024 * 1024 * 1024;

/** The fields of the advanced section that the System page owns, as the section GET returns them (it omits defaults). */
export interface AdvancedBody {
  listen_addr?: string;
  cache_size_mb?: number;
  metadata_cache_mb?: number;
  codec_concurrency?: number;
  blocking_threads?: number;
  log_level?: string;
  config_sync_bucket?: string;
  /** Bytes, or the word `auto` (the server omits `auto`). */
  max_object_size?: number | 'auto';
  tls?: { enabled?: boolean; cert_path?: string | null; key_path?: string | null };
}

/** The YAML path of each field that an environment variable can take over. */
export const PATH = {
  maxObjectSize: 'advanced.max_object_size',
  listen: 'advanced.listen_addr',
  tls: 'advanced.tls.enabled',
  logLevel: 'advanced.log_level',
  syncBucket: 'advanced.config_sync_bucket',
} as const;

/** What the page tells about a field that an environment variable sets. */
export function envNote(o: EnvOverride | null): string | undefined {
  return o ? envOverrideHelp(o) : undefined;
}

// ───────────────────────────── Storage ─────────────────────────────

const TONE: Record<StorageTone, StatusTone> = { ACCENT_GREEN: 'ok', ACCENT_BLUE: 'neutral', ACCENT_AMBER: 'warn', ACCENT_RED: 'bad' };

export interface StorageFacts {
  title: string;
  tone: StatusTone;
  /** One sentence per line. */
  lines: string[];
  /** The last, quiet line: what to do or what happens next. */
  hint?: string;
  /** The disk paths that the lines name. */
  paths: string[];
}

/** The Storage group of an admin status (words come from the one table the classic card uses). */
export function storageFacts(status: AdminStorageStatus): StorageFacts {
  const copy = storageCardCopy(status);
  return { title: copy.title, tone: TONE[copy.tone], lines: copy.lines, hint: copy.hint, paths: copy.paths };
}

/** The limit on the largest file, in words, with its source. */
export function largestFileFacts(limits: DerivedLimits | null | undefined, bytes: number): { value: string; source: string } {
  const l = limits?.max_object_size;
  if (!l) return { value: sizeWords(bytes), source: '' };
  return { value: sizeWords(l.bytes), source: limitSourceWords(l.source, 'DGP_MAX_OBJECT_SIZE') };
}

/** The text of the largest-file field for a stored value: empty is Automatic. */
export function limitText(stored: AdvancedBody['max_object_size']): string {
  return typeof stored === 'number' ? String(Math.round((stored / GIB) * 100) / 100) : '';
}

/** The error of the typed limit (GiB), or undefined. Empty is Automatic. */
export function limitError(text: string): string | undefined {
  return limitSizeError(text) ?? undefined;
}

/** The change that the typed limit makes: Automatic removes the stored value (merge patch `null`). */
export function limitPatch(text: string): { max_object_size: number | null } {
  const t = text.trim();
  return { max_object_size: t === '' ? null : Math.round(Number(t) * GIB) };
}

/** What the dry run says when the limit changes. */
export function limitEffect(text: string, autoBytes: number | undefined): string {
  const t = text.trim();
  if (t === '') {
    return `The largest file follows the size of the disk again${autoBytes ? `: ${sizeWords(autoBytes)} now` : ''}. It can move when the disk changes size`;
  }
  return `Files above ${Number(t).toLocaleString('en-US')} GiB are refused. Files that are stored now keep their size`;
}

// ───────────────────────────── Space limits ─────────────────────────────

/** A caption line of one derived limit: who decided it, then the one fact that is left. */
export function limitBelow(source: string, detail: string, envVar?: string): string {
  const who = limitSourceWords(source, envVar);
  const rest = detail
    .replace(/^(?:(?:auto|explicit|env|invalid-auto|set by [A-Za-z0-9_]+): ?)+/, '')
    .replace(/^set by [A-Za-z0-9_]+$/, '')
    .trim();
  return rest ? `${who}. ${rest.charAt(0).toUpperCase()}${rest.slice(1)}` : who;
}

// ───────────────────────────── Listener and TLS ─────────────────────────────

export const LISTEN_DEFAULT = '0.0.0.0:9000';
export const RESTART_NOTE = 'A change takes effect after a restart of the proxy';

export const listenError = (text: string): string | undefined => v.optional(v.hostPort())(text) ?? undefined;

/** Empty removes the stored address: the default applies. */
export const listenPatch = (text: string): { listen_addr: string | null } => ({ listen_addr: text.trim() || null });

export interface TlsForm {
  enabled: boolean;
  cert: string;
  key: string;
}

export function tlsForm(tls: AdvancedBody['tls']): TlsForm {
  return { enabled: tls?.enabled === true, cert: tls?.cert_path ?? '', key: tls?.key_path ?? '' };
}

/** One path without the other: the proxy refuses to start with it (tls.rs). */
export function tlsError(f: TlsForm): string | undefined {
  if (!f.enabled) return undefined;
  return Boolean(f.cert.trim()) !== Boolean(f.key.trim()) ? 'Set both paths, or leave both empty for a self-signed certificate' : undefined;
}

/** Only the TLS fields that changed from `stored` (an empty path removes it); turning TLS off keeps the stored paths. Null: no change. */
export function tlsPatch(f: TlsForm, stored: TlsForm): { tls: { enabled?: boolean; cert_path?: string | null; key_path?: string | null } } | null {
  const tls: { enabled?: boolean; cert_path?: string | null; key_path?: string | null } = {};
  if (f.enabled !== stored.enabled) tls.enabled = f.enabled;
  if (f.enabled && f.cert.trim() !== stored.cert.trim()) tls.cert_path = f.cert.trim() || null;
  if (f.enabled && f.key.trim() !== stored.key.trim()) tls.key_path = f.key.trim() || null;
  return Object.keys(tls).length > 0 ? { tls } : null;
}

export function tlsEffect(f: TlsForm): string {
  if (!f.enabled) return 'The proxy speaks plain HTTP after a restart. Put a reverse proxy in front of it that ends TLS';
  return f.cert.trim() ? 'The proxy serves HTTPS with your certificate after a restart' : 'The proxy serves HTTPS with a certificate that it makes itself after a restart. Clients must trust it';
}

export function tlsSummary(tls: AdvancedBody['tls']): { value: string; below?: string } {
  const f = tlsForm(tls);
  if (!f.enabled) return { value: 'Off', below: 'The proxy speaks plain HTTP' };
  return { value: 'On', below: f.cert ? `Certificate ${f.cert}` : 'A self-signed certificate that the proxy makes at start' };
}

// ───────────────────────────── Caches ─────────────────────────────

export type CacheField = 'cache_size_mb' | 'metadata_cache_mb' | 'codec_concurrency' | 'blocking_threads';

export const CACHE_FIELDS: Array<{
  id: CacheField;
  label: string;
  path: string;
  min: number;
  max: number;
  unit: string;
  /** The value that an empty field means. */
  fallback: string;
  help: string;
  restart?: boolean;
}> = [
  { id: 'cache_size_mb', label: 'Reference Cache', path: 'advanced.cache_size_mb', min: 16, max: 65536, unit: 'MiB', fallback: '100 MiB', help: 'Holds the reference files that delta reconstruction reads. 1024 MiB or more suits production' },
  { id: 'metadata_cache_mb', label: 'Metadata Cache', path: 'advanced.metadata_cache_mb', min: 1, max: 65536, unit: 'MiB', fallback: '50 MiB', help: 'Holds object metadata for HEAD and listing requests' },
  { id: 'codec_concurrency', label: 'Codec Concurrency', path: 'advanced.codec_concurrency', min: 1, max: 1024, unit: '', fallback: 'Automatic, from the CPU count', help: 'The most xdelta3 processes at once' },
  { id: 'blocking_threads', label: 'Blocking Threads', path: 'advanced.blocking_threads', min: 1, max: 8192, unit: '', fallback: '512', help: 'The size of the runtime pool for blocking work', restart: true },
];

export type CacheForm = Record<CacheField, string>;

export function cacheForm(body: AdvancedBody | null | undefined): CacheForm {
  const text = (n: number | undefined) => (n === undefined ? '' : String(n));
  return { cache_size_mb: text(body?.cache_size_mb), metadata_cache_mb: text(body?.metadata_cache_mb), codec_concurrency: text(body?.codec_concurrency), blocking_threads: text(body?.blocking_threads) };
}

export function cacheErrors(f: CacheForm): Partial<Record<CacheField, string>> {
  const out: Partial<Record<CacheField, string>> = {};
  for (const c of CACHE_FIELDS) {
    const e = v.optional(v.integer({ min: c.min, max: c.max }))(f[c.id]);
    if (e) out[c.id] = e;
  }
  return out;
}

/** Only the fields that changed and that no variable owns; an empty field removes its value. */
export function cachePatch(f: CacheForm, stored: CacheForm, owned: ReadonlySet<CacheField>): Partial<Record<CacheField, number | null>> {
  const out: Partial<Record<CacheField, number | null>> = {};
  for (const c of CACHE_FIELDS) {
    if (owned.has(c.id) || f[c.id].trim() === stored[c.id].trim()) continue;
    out[c.id] = f[c.id].trim() === '' ? null : Number(f[c.id]);
  }
  return out;
}

export function cacheValue(c: (typeof CACHE_FIELDS)[number], body: AdvancedBody | null | undefined): string {
  const n = body?.[c.id];
  return n === undefined ? c.fallback : `${n.toLocaleString('en-US')}${c.unit ? ` ${c.unit}` : ''}`;
}

// ───────────────────────────── Logging ─────────────────────────────

export const LOG_OPTIONS = [...LOG_LEVEL_PRESETS.map((p) => ({ value: p.value as string, label: p.label })), { value: CUSTOM_LOG_LEVEL, label: 'Custom' }];

/** The level in words: a preset's name, or the filter text. */
export function logLevelWords(level: string | undefined): string {
  const r = logLevelRadio(level, false);
  return LOG_OPTIONS.find((o) => o.value === r.value && o.value !== CUSTOM_LOG_LEVEL)?.label ?? (level || '');
}

/** The radio that shows for a stored value and the user's pick of Custom. */
export const logRadio = logLevelRadio;

/** Custom needs text: an empty filter would mean the default, which a preset says better. */
export function logError(radio: string, custom: string): string | undefined {
  return radio === CUSTOM_LOG_LEVEL && custom.trim() === '' ? 'Enter a filter, or pick a level' : undefined;
}

export function logPatch(radio: string, custom: string): { log_level: string } {
  return { log_level: radio === CUSTOM_LOG_LEVEL ? custom.trim() : radio };
}

// ───────────────────────────── Config database sync ─────────────────────────────

export const syncError = (text: string): string | undefined => v.optional(v.bucketName())(text) ?? undefined;
export const syncPatch = (text: string): { config_sync_bucket: string | null } => ({ config_sync_bucket: text.trim() || null });

/** Off, running on the stored bucket (or failing, by its health), or waiting for a restart (the stored bucket is not the running one). */
export function syncState(stored: string | undefined, running: string | null | undefined, health?: SyncStatus | null): { tone: StatusTone; value: string; below: string } {
  const s = stored ?? '';
  const r = running ?? '';
  if (!s && !r) return { tone: 'neutral', value: 'Off', below: 'This instance does not share its user database' };
  if (s === r) {
    const problem = syncProblem(health);
    if (problem) return { tone: 'bad', value: 'Failing', below: `Shares the user database through the bucket ${s}. ${problem}` };
    return { tone: 'ok', value: 'Active', below: `Shares the user database through the bucket ${s}` };
  }
  if (!s) return { tone: 'warn', value: 'Turns off after a restart', below: `It still shares the user database through ${r}` };
  return { tone: 'warn', value: 'Starts after a restart', below: `The bucket ${s} takes effect at the next start` };
}

export function syncEffect(text: string): string {
  return text.trim()
    ? `After a restart, this instance shares users, groups, providers and mapping rules through the bucket ${text.trim()}. Every instance must use the same bucket`
    : 'After a restart, this instance keeps its user database to itself';
}

// ───────────────────────────── Request limits ─────────────────────────────

/** The request timeout, in both interfaces. */
export const REQUEST_TIMEOUT_HELP =
  'A request that takes longer ends with HTTP 504. A large upload body, an encode or decode, and a transfer to or from the backend do not count: they end when they stall';

export const REQUEST_LIMITS = [
  { id: 'request_timeout_secs', label: 'Request Timeout', env: 'DGP_REQUEST_TIMEOUT_SECS', unit: 'seconds', help: REQUEST_TIMEOUT_HELP },
  { id: 'max_concurrent_requests', label: 'Concurrent Requests', env: 'DGP_MAX_CONCURRENT_REQUESTS', unit: '', help: 'More requests wait until a slot is free' },
  { id: 'max_multipart_uploads', label: 'Multipart Uploads', env: 'DGP_MAX_MULTIPART_UPLOADS', unit: '', help: 'The most multipart uploads at once' },
] as const;

export function requestLimitBelow(help: string, env: string): string {
  return `${help}. Set by ${env}; a change needs a restart`;
}

// ───────────────────────────── Encryption witness ─────────────────────────────

export const WITNESS_ID = 'encryption-witness';

export const WITNESS_TONE = { agree: 'ok', mismatch: 'warn', unknown: 'warn', unavailable: 'bad' } as const;

// ───────────────────────────── Backup ─────────────────────────────

export const BACKUP_NOTE =
  'The file holds the access keys, user secrets and backend credentials in plain text. Store it like a password. Secrets that come from environment variables are not in the file';

export const RESTORE_WARNING = 'A restore can replace the users, groups, providers and configuration of this instance';
