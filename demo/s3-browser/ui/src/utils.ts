/** THE byte label of the UI ("1.5 KiB"): binary units with IEC labels,
 *  because every server limit (quota, object size, cache size) is binary
 *  (UX harvest D25). Sign-aware (a negative delta reads "-1.5 KiB");
 *  sub-byte input stays in B; the unit clamps at PiB; non-finite input
 *  renders "—". The source test `byteFormat.test.ts` refuses a second
 *  formatter and decimal unit labels. */
export function formatBytes(bytes: number): string {
  return formatWithUnits(bytes, ['B', 'KiB', 'MiB', 'GiB', 'TiB', 'PiB']);
}

function formatWithUnits(bytes: number, units: readonly string[]): string {
  if (!Number.isFinite(bytes)) return '—';
  const sign = bytes < 0 ? '-' : '';
  const abs = Math.abs(bytes);
  // The shown number is rounded first: a value that rounds to 1024 moves up to the next unit.
  const shown = (i: number) => (i === 0 ? Math.round(abs) : Number((abs / Math.pow(1024, i)).toFixed(1)));
  let i = 0;
  while (i < units.length - 1 && (abs >= Math.pow(1024, i + 1) || shown(i) >= 1024)) i += 1;
  return i === 0 ? `${sign}${shown(0)} B` : `${sign}${(abs / Math.pow(1024, i)).toFixed(1)} ${units[i]}`;
}

/** Dashboard "Cache entries" subtitle: the USED bytes over the entry count. */
export function cacheEntrySubtitle(usedBytes: number, maxBytes: number, entries: number): string {
  if (maxBytes <= 0) return 'Cache disabled';
  // No entries: say so, not "0 B average" (and not a division by zero).
  if (entries === 0) return 'Empty';
  return `${formatBytes(usedBytes / entries)} average per entry`;
}

/** Extract the display name from a full S3 key given the current prefix */
export function displayName(key: string, prefix: string): string {
  return key.startsWith(prefix) ? key.slice(prefix.length) : key;
}

/** Last path segment of an S3 key (the bare filename). Falls back to the key itself. */
export function getFileName(key: string): string {
  return key.split('/').pop() || key;
}

/** Hand `url` to the browser's own downloader (streams to disk; no Blob). `said` tells the user: no download is silent. */
export function downloadFromUrl(url: string, filename: string, said: () => void): void {
  const a = document.createElement('a');
  a.href = url;
  a.download = filename;
  a.rel = 'noopener';
  document.body.appendChild(a);
  a.click();
  document.body.removeChild(a);
  said();
}

/** Save `blob` as a file. `said` tells the user: no download is silent. */
export function downloadBlob(blob: Blob, filename: string, said: () => void): void {
  const url = URL.createObjectURL(blob);
  try {
    const a = document.createElement('a');
    a.href = url;
    a.download = filename;
    document.body.appendChild(a);
    a.click();
    document.body.removeChild(a);
  } finally {
    URL.revokeObjectURL(url);
  }
  said();
}

/** A field name as plain text in a sentence: lowercase, except an initialism such as URL or ID. */
export function inSentence(name: string): string {
  return name.split(' ').map((w) => (/[A-Z]{2}/.test(w) ? w : w.toLowerCase())).join(' ');
}

/** "1 item" / "3 items" — count-aware pluralisation. */
export function pluralize(count: number, singular: string, plural = singular + 's'): string {
  return quantity(count, singular, plural);
}

/** The noun alone, for callers that format the number themselves:
 *  `${n.toLocaleString()} ${noun(n, 'object')}`. */
export function noun(count: number, singular: string, plural = singular + 's'): string {
  return count === 1 ? singular : plural;
}

/** "1 object" / "1,200 objects": the number grouped, the noun agreeing with it. */
export function quantity(count: number, singular: string, plural = singular + 's'): string {
  return `${count.toLocaleString('en-US')} ${noun(count, singular, plural)}`;
}

/** The count line under a list: "12 users", or "3 of 12 users" while a filter hides some. */
export function listCount(shown: number, all: number, singular: string, plural = singular + 's'): string {
  return shown === all ? quantity(all, singular, plural) : `${shown.toLocaleString('en-US')} of ${quantity(all, singular, plural)}`;
}

/** One word of a sentence that agrees with `count`: `agree(n, 'is', 'are')`. */
export function agree<T>(count: number, one: T, many: T): T {
  return count === 1 ? one : many;
}

/** Split a prefix path into breadcrumb segments */
export function prefixSegments(prefix: string): { label: string; prefix: string }[] {
  if (!prefix) return [];
  const parts = prefix.replace(/\/$/, '').split('/');
  return parts.map((part, i) => ({
    label: part,
    prefix: parts.slice(0, i + 1).join('/') + '/',
  }));
}

/**
 * Parent prefix one level up from `prefix`, or `''` (bucket root) when already
 * at the top. `"a/b/c/"` → `"a/b/"`, `"a/"` → `""`, `""` → `""`. Used by the
 * keyboard "up a folder" navigation (← / Backspace).
 */
export function parentPrefix(prefix: string): string {
  if (!prefix) return '';
  const trimmed = prefix.replace(/\/$/, '');
  const idx = trimmed.lastIndexOf('/');
  return idx === -1 ? '' : trimmed.slice(0, idx + 1);
}

/**
 * Compact duration — THE unit vocabulary for every age / relative-time label:
 * "47s", "5m", "3h 21m", "3d", "2mo", "1y". Hours carry their minutes; every
 * other unit stands alone. Negative input clamps to "0s".
 */
export function formatDuration(secs: number): string {
  const s = Math.max(0, Math.floor(secs));
  if (s < 60) return `${s}s`;
  const m = Math.floor(s / 60);
  if (m < 60) return `${m}m`;
  const h = Math.floor(m / 60);
  if (h < 24) return m % 60 ? `${h}h ${m % 60}m` : `${h}h`;
  const d = Math.floor(h / 24);
  if (d < 30) return `${d}d`;
  if (d < 365) return `${Math.floor(d / 30)}mo`;
  return `${Math.floor(d / 365)}y`;
}

/**
 * Relative time in the `formatDuration` vocabulary: "just now", "5s ago",
 * "2h 21m ago". `when` is a Date, an ISO string, or epoch MILLISECONDS; null or
 * unparseable → "—". Pass `now` when a ticking caller re-renders live.
 *
 * A future instant is clock skew by default and reads "just now". Pass
 * `future: true` for genuinely scheduled times (e.g. a next retry): it then
 * reads "in 5m".
 */
export function relativeTime(
  when: Date | string | number | null | undefined,
  opts: { now?: Date | number; future?: boolean } = {},
): string {
  if (when == null) return '—';
  const t = new Date(when).getTime();
  if (Number.isNaN(t)) return '—';
  const now = opts.now == null ? Date.now() : new Date(opts.now).getTime();
  const secs = Math.floor((now - t) / 1000);
  if (secs < 0) return opts.future ? `in ${formatDuration(-secs)}` : 'just now';
  if (secs < 1) return 'just now';
  return agoText(secs);
}

/** "2h 21m ago" with non-breaking spaces: a row never wraps it to leave "ago" alone on a line. */
export function agoText(secs: number): string {
  return `${formatDuration(secs)} ago`.replace(/ /g, '\u00A0');
}

/** Detect the S3 endpoint from the current browser URL (same origin in single-port mode) */
export function detectDefaultEndpoint(): string {
  return window.location.origin;
}

/** Clamp `n` into `[lo, hi]`. Non-finite input collapses to `lo`. */
export function clamp(n: number, lo: number, hi: number): number {
  if (!Number.isFinite(n)) return lo;
  return Math.max(lo, Math.min(hi, n));
}

/** Natural (numeric) string comparator — `v2` < `v10`, `file-1` < `file-20`.
 *  Uses `localeCompare` with `{ numeric: true }`. Shared across all sort sites
 *  so the object table, bucket list, and key list never disagree. */
export function numericCompare(a: string, b: string): number {
  return a.localeCompare(b, undefined, { numeric: true, sensitivity: 'base' });
}

/** S3 key order: UTF-8 byte order, which is code point order (a plain `<`
 *  on JS strings compares UTF-16 units and puts astral characters first). */
export function codePointCompare(a: string, b: string): number {
  const ia = a[Symbol.iterator]();
  const ib = b[Symbol.iterator]();
  for (;;) {
    const ca = ia.next();
    const cb = ib.next();
    if (ca.done || cb.done) return ca.done && cb.done ? 0 : ca.done ? -1 : 1;
    const d = ca.value.codePointAt(0)! - cb.value.codePointAt(0)!;
    if (d !== 0) return d;
  }
}

/** The error shown for a path that `isAbsolutePath` rejects. */
export const ABSOLUTE_PATH_ERROR =
  'Use an absolute path, such as /var/lib/deltaglider or C:\\deltaglider.';

/**
 * True when `path` is an absolute filesystem path: POSIX (`/srv/data`) or a
 * Windows drive path (`C:\data`, `C:/data`). A relative path such as `./data`
 * resolves against the proxy's working directory, which differs between
 * systemd, Docker and a shell — so a backend directory must be absolute.
 */
export function isAbsolutePath(path: string): boolean {
  const p = path.trim();
  return p.startsWith('/') || /^[A-Za-z]:[\\/]/.test(p);
}
