// Pure logic of Settings › Buckets on the new interface: rows, marks, the URL state and the one policy write. No React, no I/O.
import type { AdminConfig, BucketUsage, EffectiveEncryption } from '../adminApi';
import { buildBucketPayload, DEFAULT_ROW_FIELDS, parseDeltaRatio, parseQuotaGib, policyMustSurvive, policyToRow, type BucketPolicyRow } from '../components/bucketPolicyPayload';
import type { TableSort } from '../kit/logic';
import type { StatusTone } from '../kit/Status';
import type { JobRow } from '../jobsView';
import { filterItems } from '../masterDetailFilter';
import { about, counterOf, NOT_SCANNED, type Counter } from '../usageCounter';
import { formatBytes, listCount, quantity as plural } from '../utils';
import { leftoverCountText, leftoverSentence } from '../bucketLeftovers';
import { listSort, listSortValue } from './listQuery';
import { bucketSavingsText } from './objectsView';
import { fieldSentence } from './usersView';

type Policy = NonNullable<AdminConfig['bucket_policies']>[string];
type Origin = { name: string; backend_name?: string | null; unavailable?: string | null; read_only?: string | null; effective_encryption?: EffectiveEncryption | null };

export type PublicMode = BucketPolicyRow['publicMode'];

/** One bucket as the list and the page show it: the server's answers, joined by name. */
export interface BucketRow {
  name: string;
  /** The backend that holds the bucket now (null: not known). */
  backend: string | null;
  unavailable: string | null;
  readOnly: string | null;
  /** The server's answer (`effective_encryption`); the UI never resolves it itself. */
  effective: EffectiveEncryption | null;
  /** The stored settings as the edit model; defaults when the bucket has none. */
  settings: BucketPolicyRow;
  /** The usage counter (null: unknown: no counter for this session or bucket, or one that no scan reconciled and that reads zero). */
  usage: Counter | null;
  /** A scan of the whole bucket runs now. */
  scanning: boolean;
  /** Settings for a name with no bucket: they apply when it is created. */
  missing: boolean;
}

/** The settings of a bucket with no stored policy. */
function defaultSettings(name: string): BucketPolicyRow {
  return { _id: name, name, ...DEFAULT_ROW_FIELDS, public_prefixes: [] };
}

/** The row of one bucket from the three reads; `policy` undefined = no stored settings. */
function bucketRow(origin: Origin, policy: Policy | undefined, usage: BucketUsage | undefined): BucketRow {
  return {
    name: origin.name,
    backend: origin.backend_name ?? null,
    unavailable: origin.unavailable ?? null,
    readOnly: origin.read_only ?? null,
    effective: origin.effective_encryption ?? null,
    settings: policy ? policyToRow(origin.name, policy) : defaultSettings(origin.name),
    usage: counterOf(usage),
    scanning: Boolean(usage?.running),
    missing: false,
  };
}

/** Every bucket, then the stored settings of names with no bucket. */
export function bucketRows(origins: readonly Origin[], policies: AdminConfig['bucket_policies'] | undefined, usage: readonly BucketUsage[] | null | undefined): BucketRow[] {
  const byBucket = new Map((usage ?? []).map((u) => [u.bucket, u]));
  const rows = origins.map((o) => bucketRow(o, policies?.[o.name], byBucket.get(o.name)));
  const known = new Set(origins.map((o) => o.name));
  for (const [name, p] of Object.entries(policies ?? {})) {
    if (!known.has(name) && p) rows.push({ ...bucketRow({ name, backend_name: p.backend ?? null }, p, undefined), missing: true });
  }
  return rows;
}

/** The line under the list: the buckets shown out of all (settings with no bucket are no bucket), then the names that have settings and no bucket. */
export function bucketsFooter(shown: readonly BucketRow[], all: readonly BucketRow[]): string {
  const real = (rows: readonly BucketRow[]) => rows.filter((r) => !r.missing).length;
  return listCount(real(shown), real(all), 'bucket') + leftoverCountText(shown.length - real(shown));
}

/** The public prefixes of stored settings, as the wire spells them. */
export function publicPrefixes(s: Pick<BucketPolicyRow, 'publicMode' | 'public_prefixes'>): string[] {
  return s.publicMode === 'prefixes' ? s.public_prefixes.map((p) => p.value) : [];
}


/** The mark of a bucket that a one-off job holds, as the classic list says it: "Busy 3%". A migrate that only deletes its old copies lets writes work. */
export function jobMark(job: Pick<JobRow, 'kind' | 'phase' | 'percent'> | null | undefined): { tone: StatusTone; label: string } | null {
  if (!job) return null;
  if (job.kind === 'migrate' && job.phase === 'cleanup') return { tone: 'neutral', label: 'Job finishing' };
  return { tone: 'warn', label: job.percent != null ? `Busy ${job.percent}%` : 'Busy' };
}

/** The marks of a bucket in words (colour is never the only signal), most important first; `job` is the one that holds the bucket now. */
export function bucketMarks(
  row: Pick<BucketRow, 'unavailable' | 'readOnly' | 'effective' | 'settings' | 'missing'>,
  job?: Pick<JobRow, 'kind' | 'phase' | 'percent'> | null,
): Array<{ tone: StatusTone; label: string }> {
  const out: Array<{ tone: StatusTone; label: string }> = [];
  const busy = jobMark(job);
  if (busy) out.push(busy);
  if (row.missing) out.push({ tone: 'warn', label: 'No bucket' });
  if (row.unavailable) out.push({ tone: 'bad', label: 'Unavailable' });
  if (row.readOnly) out.push({ tone: 'bad', label: 'Read-only' });
  const s = row.settings;
  if (s.publicMode === 'entire') out.push({ tone: 'warn', label: 'Public' });
  else if (s.publicMode === 'prefixes') out.push({ tone: 'warn', label: `${plural(s.public_prefixes.length, 'public prefix', 'public prefixes')}` });
  if (row.effective?.encrypts) out.push({ tone: 'neutral', label: 'Encrypted' });
  if (s.quota_bytes !== null) out.push({ tone: 'neutral', label: `Quota ${formatBytes(s.quota_bytes)}` });
  return out;
}

/** The size of a bucket as a list shows it: "4.0 GiB", "≈ 4.0 GiB" for an estimate, "Not scanned" for none. */
export function sizeText(usage: Counter | null): string {
  return usage ? `${about(usage)}${formatBytes(usage.logical_bytes)}` : NOT_SCANNED;
}

/** The savings of a bucket's counter ("37% saved"), or null. */
export function savingsOf(row: Pick<BucketRow, 'usage'>): string | null {
  return row.usage ? bucketSavingsText(row.usage) : null;
}

export type BucketColumn = 'name' | 'backend' | 'size';
const COLUMNS: readonly BucketColumn[] = ['name', 'backend', 'size'];
const DEFAULT_SORT: TableSort<BucketColumn> = { column: 'name', order: 'ascend' };

/** The list state in a query string: the filter (`?q=`), the backend (`?backend=`) and the sort. */
export function parseBucketsQuery(search: string): { q: string; backend: string; sort: TableSort<BucketColumn>; open: string } {
  const p = new URLSearchParams(search.startsWith('?') ? search.slice(1) : search);
  return { q: p.get('q') ?? '', backend: p.get('backend') ?? '', sort: listSort(p.get('sort'), COLUMNS, DEFAULT_SORT), open: p.get('bucket') ?? '' };
}

/** The `?sort=` value, or '' for the default (names A–Z). */
export function bucketSortValue(sort: TableSort<BucketColumn>): string {
  return listSortValue(sort, DEFAULT_SORT);
}

/** The rows to show: of one backend, filtered by name, then sorted (size: unknown last; ties by name). */
export function visibleBuckets(rows: BucketRow[], q: string, backend: string, sort: TableSort<BucketColumn>): BucketRow[] {
  const mine = backend ? rows.filter((r) => r.backend === backend) : rows;
  const shown = filterItems(mine, q.trim(), (r) => [r.name]);
  const byName = (a: BucketRow, b: BucketRow) => a.name.localeCompare(b.name);
  const size = (r: BucketRow) => r.usage?.logical_bytes ?? -1;
  const cmp =
    sort.column === 'size'
      ? (a: BucketRow, b: BucketRow) => size(a) - size(b) || byName(a, b)
      : sort.column === 'backend'
        ? (a: BucketRow, b: BucketRow) => (a.backend ?? '').localeCompare(b.backend ?? '') || byName(a, b)
        : byName;
  const sorted = [...shown].sort(cmp);
  return sort.order === 'descend' ? sorted.reverse() : sorted;
}

/** One change of a bucket's settings, as the page sends it. */
export type BucketChange =
  | { field: 'public'; mode: 'none' | 'entire' }
  | { field: 'prefixes'; prefixes: string[] }
  | { field: 'compression'; value: boolean | null }
  | { field: 'ratio'; value: number | null }
  | { field: 'quota'; value: number | null }
  | { field: 'alias'; value: string };

/** The settings after one change; every other field stays as stored. */
function withChange(s: BucketPolicyRow, change: BucketChange): BucketPolicyRow {
  switch (change.field) {
    case 'public':
      return { ...s, publicMode: change.mode, public_prefixes: [] };
    case 'prefixes':
      return { ...s, publicMode: change.prefixes.length > 0 ? 'prefixes' : 'none', public_prefixes: change.prefixes.map((value) => ({ id: value, value })) };
    case 'compression':
      return { ...s, compression: change.value };
    case 'ratio':
      return { ...s, max_delta_ratio: change.value };
    case 'quota':
      return { ...s, quota_bytes: change.value };
    case 'alias':
      return { ...s, alias: change.value.trim() };
  }
}

/**
 * The storage-section merge body of one change to bucket `name`, from the
 * stored policy of a fresh read (undefined: none). Every field of the bucket
 * is sent as stored, so the merge cannot keep a stale one; settings that are
 * all defaults remove the policy, unless it holds the bucket's own encryption
 * or a field this page does not model. Null: nothing to send.
 */
export function bucketChangeBody(name: string, policy: Policy | undefined, change: BucketChange): { buckets: Record<string, unknown> } | null {
  const next = withChange(policy ? policyToRow(name, policy) : defaultSettings(name), change);
  const res = buildBucketPayload([next], policy ? [name] : [], policy && policyMustSurvive(policy) ? [name] : []);
  if (!res.ok) throw new Error(res.error);
  return Object.keys(res.body.buckets).length > 0 ? res.body : null;
}

/** Why a public prefix cannot be added (the server drops such a prefix), or undefined. The stored form has no leading `/`. */
export function prefixError(text: string, existing: readonly string[]): string | undefined {
  const t = text.trim();
  if (!t) return 'Enter a prefix';
  if (/^\/+$/.test(t)) return 'A bare / is the whole bucket. Choose Entire Bucket for that';
  const p = normalPrefix(t);
  // A prefix is matched as plain text: a pattern character names no objects but those that hold it.
  if (/[*?]/.test(p)) return 'A prefix is a folder name, not a pattern: * and ? are not wildcards. Type a folder such as builds/';
  if (p.includes('..') || p.includes('//') || p.includes('\0')) return 'A prefix cannot hold .. or //';
  if (!p.endsWith('/')) return `End the prefix with /, such as ${p}/. Without it, ${p}-old/ is public too`;
  if (existing.includes(p)) return 'This prefix is in the list';
  return undefined;
}

/** A note (not an error) for a prefix that is valid but often a typo: a space or a tab in it. */
export function prefixNote(text: string): string | undefined {
  return /\s/.test(text.trim()) ? 'This prefix has a space. Keep it only if the folder name has one: the prefix must match the name exactly' : undefined;
}

/** A prefix as the server stores it: no leading `/`. */
export function normalPrefix(text: string): string {
  return text.trim().replace(/^\/+/, '');
}

/** The quota field's text as bytes (null: no quota), or the error in a field sentence. */
export function quotaInput(text: string): { ok: true; bytes: number | null } | { ok: false; error: string } {
  const r = parseQuotaGib(text);
  return r.ok ? r : { ok: false, error: fieldSentence(r.error) };
}

/** The cutoff field's text as a ratio (null: the global default), or the error in a field sentence. */
export function ratioInput(text: string): { ok: true; ratio: number | null } | { ok: false; error: string } {
  const r = parseDeltaRatio(text);
  return r.ok ? r : { ok: false, error: fieldSentence(r.error) };
}

/** The quota as the field shows it: GiB with no unit (the row names it), '' for none. */
export function quotaText(bytes: number | null): string {
  if (bytes === null) return '';
  const gib = bytes / 1024 ** 3;
  // A small quota keeps its digits: it never reads "0" (the field refuses a typed 0).
  if (bytes > 0 && gib < 0.001) return gib.toFixed(Math.min(12, Math.ceil(-Math.log10(gib)) + 3)).replace(/0+$/, '');
  return String(Number(gib.toFixed(3)));
}

/** How much of the quota the counter says is used, or null. */
export function quotaUseText(quota: number | null, usage: BucketRow['usage']): string | null {
  // An estimate can be short: it never says how much of the quota is used.
  if (quota === null || !usage || usage.approximate) return null;
  const pct = Math.min(999, Math.round((usage.logical_bytes / quota) * 100));
  return `${formatBytes(usage.logical_bytes)} of ${formatBytes(quota)} used (${pct}%)`;
}

/** The compression choice of the settings, as the dropdown names it. */
export type CompressionChoice = 'inherit' | 'on' | 'off';
export function compressionChoice(value: boolean | null): CompressionChoice {
  return value === null ? 'inherit' : value ? 'on' : 'off';
}
export function compressionValue(choice: CompressionChoice): boolean | null {
  return choice === 'inherit' ? null : choice === 'on';
}

/** A new bucket's name: the server's rules (bucketName.ts) and a free name. */
export function newBucketNameError(name: string, existing: readonly string[], ruleError: string | null): string | undefined {
  const n = name.trim();
  if (!n) return 'Enter a name';
  if (ruleError) return fieldSentence(ruleError);
  return existing.includes(n) ? 'A bucket with this name exists' : undefined;
}

/** The body of Delete Bucket, from the count of a small listing; `counted` is the running counter of the bucket, when known. */
export type ContentCheck = { state: 'checking' } | { state: 'known'; count: number; truncated: boolean } | { state: 'error' };
export function deleteBucketText(name: string, check: ContentCheck, policy: Policy | undefined, counted?: number): { text: string; blocked: boolean } {
  const kept = policy ? ` ${leftoverSentence(policy)}` : '';
  switch (check.state) {
    case 'checking':
      return { text: `Checking whether ${name} is empty…`, blocked: true };
    case 'error':
      return { text: `The contents of the bucket could not be checked. The proxy deletes only an empty bucket.${kept} This cannot be undone`, blocked: false };
    case 'known':
      if (check.count === 0) return { text: `The bucket is empty.${kept} This cannot be undone`, blocked: false };
      return {
        // The listing stops at a cap: the counter of the bucket page gives the number that page shows.
        text: `${name} holds ${check.truncated ? (counted !== undefined && counted >= check.count ? plural(counted, 'object') : `${check.count} or more objects`) : plural(check.count, 'object')}. The proxy deletes only an empty bucket: delete or move the objects first`,
        blocked: true,
      };
  }
}

/** The stored settings of the bucket (a policy, even all defaults); undefined when none. */
export function storedSettings(policies: AdminConfig['bucket_policies'] | undefined, name: string): Policy | undefined {
  return policies?.[name];
}

/** What the Storage group says of an object's ETag in an `opaque_etag` bucket. */
export const OPAQUE_ETAG_WORDS = 'The stored ETag, not the MD5 of the content';

/**
 * The rows that the Encryption row of the Storage group adds, from the
 * server's `effective_encryption`: the old bucket names whose sealed objects
 * the bucket also opens, and the ETag form. None when neither applies.
 */
export function encryptionExtraRows(eff: EffectiveEncryption | null): Array<{ label: string; value: string }> {
  const rows: Array<{ label: string; value: string }> = [];
  if (eff?.previous_locations?.length) rows.push({ label: 'Also opens objects sealed for', value: eff.previous_locations.join(', ') });
  if (eff?.opaque_etag) rows.push({ label: 'ETags', value: OPAQUE_ETAG_WORDS });
  return rows;
}
