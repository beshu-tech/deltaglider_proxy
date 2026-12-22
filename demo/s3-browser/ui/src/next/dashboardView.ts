/**
 * The figures of the Dashboard, from one `/_/metrics` scrape and the usage
 * counters. Same sources and formatters as the classic dashboard, so the two
 * show the same values (see dashboardParity.test.tsx). Pure.
 */
import type { BucketUsage } from '../adminApi';
import { fmtDuration, fmtNum, fmtPct } from '../components/dashboard/chartDefaults';
import { fmtLatencyBound, fmtRatioBound, histogramBars, histStats, nonZeroByLabel, val, type ParsedMetric } from '../components/dashboard/prometheus';
import { backendTypeWords } from '../backendTypeWords';
import { operationWords } from '../words';
import { biggestSaveSentence, monthlyCost, storedAboveOriginalNote, summarizeScopeSavings } from '../savings';
import { scanCallToAction } from '../scanQueue';
import { counterOf, NOT_SCANNED } from '../usageCounter';
import { cacheMissSeverity, serverErrorSeverity } from '../statusTone';
import { cacheEntrySubtitle, formatBytes, noun, relativeTime } from '../utils';
import type { Column, Meter, SplitBar } from '../kit/Chart';
import { NO_VALUE } from '../kit/logic';
import type { StatusTone } from '../kit/Status';

type Metrics = Map<string, ParsedMetric>;

const STATUS_CLASSES = ['2xx', '3xx', '4xx', '5xx'];

function sumOf(m: Metrics, name: string): number {
  return m.get(name)?.samples.reduce((a, s) => a + s.value, 0) ?? 0;
}

function meters(list: { name: string; value: number }[]): Meter[] {
  return list.map((d) => ({ name: d.name, value: d.value, text: fmtNum(d.value) }));
}

function severityTone(s: 'neutral' | 'good' | 'warn' | 'bad'): StatusTone {
  return s === 'good' ? 'ok' : s;
}

/** "45s", "10m", "3h 2m"; null when the scrape has no start time. */
export function uptimeText(startSeconds: number, now: number): string | null {
  if (startSeconds <= 0) return null;
  const s = Math.max(0, Math.floor(now / 1000 - startSeconds));
  if (s < 60) return `${s}s`;
  if (s < 3600) return `${Math.floor(s / 60)}m`;
  return `${Math.floor(s / 3600)}h ${Math.floor((s % 3600) / 60)}m`;
}

/** A time value, or NO_VALUE when nothing was measured. */
function duration(count: number, avg: number): string {
  return count > 0 && avg > 0 ? fmtDuration(avg) : NO_VALUE;
}

export function dashboardFigures(m: Metrics, { now, version }: { now: number; version: string | undefined }) {
  const byOp: Record<string, number> = {};
  const byStatus: Record<string, number> = {};
  for (const s of m.get('deltaglider_http_requests_total')?.samples ?? []) {
    const op = s.labels.operation || 'unknown';
    byOp[op] = (byOp[op] ?? 0) + s.value;
    const status = `${s.labels.status?.[0]}xx`;
    byStatus[status] = (byStatus[status] ?? 0) + s.value;
  }
  const operations = Object.entries(byOp).filter(([, v]) => v > 0).map(([name, value]) => ({ name: operationWords(name), value })).sort((a, b) => b.value - a.value);
  const total = operations.reduce((a, d) => a + d.value, 0);
  const serverErrors = byStatus['5xx'] ?? 0;
  const latency = histStats(m, 'deltaglider_http_request_duration_seconds');

  const build = m.get('deltaglider_build_info')?.samples[0]?.labels;
  const shownVersion = version || build?.version;
  const backend = build?.backend_type;
  const uptime = uptimeText(val(m, 'process_start_time_seconds'), now);
  const caption = [
    shownVersion && `Version ${shownVersion}`,
    backend && backendTypeWords(backend),
    uptime && `up ${uptime}`,
    val(m, 'process_peak_rss_bytes') > 0 && `peak memory ${formatBytes(val(m, 'process_peak_rss_bytes'))}`,
  ].filter(Boolean).join(' · ');

  const used = val(m, 'deltaglider_cache_size_bytes');
  const max = val(m, 'deltaglider_cache_max_bytes');
  const util = val(m, 'deltaglider_cache_utilization_ratio');
  const missRate = val(m, 'deltaglider_cache_miss_rate_ratio');
  const hits = val(m, 'deltaglider_cache_hits_total');
  const misses = val(m, 'deltaglider_cache_misses_total');
  const lookups = hits + misses;
  const cacheSeverity = cacheMissSeverity(missRate, lookups);
  const entries = val(m, 'deltaglider_cache_entries');

  const encode = histStats(m, 'deltaglider_delta_encode_duration_seconds');
  const decode = histStats(m, 'deltaglider_delta_decode_duration_seconds');
  const ratio = histStats(m, 'deltaglider_delta_compression_ratio');
  const slots = val(m, 'deltaglider_codec_semaphore_available');
  const upload = histStats(m, 'deltaglider_http_request_size_bytes');
  const download = histStats(m, 'deltaglider_http_response_size_bytes');

  const attempts = sumOf(m, 'deltaglider_auth_attempts_total');
  const rejected = sumOf(m, 'deltaglider_auth_failures_total');

  return {
    caption,
    memory: val(m, 'process_peak_rss_bytes') > 0 ? formatBytes(val(m, 'process_peak_rss_bytes')) : NO_VALUE,
    requests: {
      total: fmtNum(total),
      latency: duration(latency.count, latency.avg),
      errorRate: total > 0 ? fmtPct(serverErrors / total) : NO_VALUE,
      errorTone: total > 0 ? severityTone(serverErrorSeverity(serverErrors, total)) : ('neutral' as StatusTone),
      errors: total > 0 ? `${fmtNum(serverErrors)} of ${fmtNum(total)} ${noun(total, 'request')}` : null,
      clientErrors: fmtNum(byStatus['4xx'] ?? 0),
    },
    statuses: meters(STATUS_CLASSES.filter((s) => (byStatus[s] ?? 0) > 0).map((name) => ({ name, value: byStatus[name] }))),
    operations: meters(operations),
    latency: histogramColumns(m, 'deltaglider_http_request_duration_seconds', fmtLatencyBound),
    disks: diskMeters(m),
    cache: {
      utilization: fmtPct(util),
      utilizationRatio: util,
      utilizationTone: (util > 0.9 ? 'bad' : util > 0.7 ? 'warn' : 'neutral') as StatusTone,
      used: `${formatBytes(used)} of ${formatBytes(max)}`,
      hitRate: cacheSeverity === 'neutral' ? NO_VALUE : fmtPct(1 - missRate),
      hitTone: severityTone(cacheSeverity),
      hitHint:
        lookups === 0
          ? 'No lookups since the proxy started'
          : cacheSeverity === 'neutral'
            ? 'Too few lookups to judge the cache yet'
            : cacheSeverity === 'bad'
              ? 'More than half of the lookups miss: the cache is too small'
              : 'Each miss is a full read from the backend',
      lookups: `${fmtNum(hits)} ${noun(hits, 'hit')} · ${fmtNum(misses)} ${noun(misses, 'miss', 'misses')}`,
      entries: fmtNum(entries),
      perEntry: cacheEntrySubtitle(used, max, entries),
    },
    codec: {
      encode: duration(encode.count, encode.avg),
      encodes: `${fmtNum(encode.count)} ${noun(encode.count, 'encode')}`,
      decode: duration(decode.count, decode.avg),
      decodes: `${fmtNum(decode.count)} ${noun(decode.count, 'decode')}`,
      compression: ratio.count > 0 ? fmtPct(ratio.avg) : NO_VALUE,
      slots: fmtNum(slots),
      slotsTone: (slots === 0 ? 'bad' : 'neutral') as StatusTone,
    },
    decisions: meters(nonZeroByLabel(m, 'deltaglider_delta_decisions_total', 'decision')),
    compression: histogramColumns(m, 'deltaglider_delta_compression_ratio', fmtRatioBound),
    sizes: {
      upload: upload.count > 0 ? formatBytes(upload.avg) : NO_VALUE,
      uploads: `${fmtNum(upload.count)} ${noun(upload.count, 'upload')}`,
      download: download.count > 0 ? formatBytes(download.avg) : NO_VALUE,
      downloads: `${fmtNum(download.count)} ${noun(download.count, 'download')}`,
    },
    auth:
      attempts > 0
        ? {
            accepted: fmtNum(attempts - rejected),
            rejected: fmtNum(rejected),
            rejectedTone: (rejected > 0 ? 'bad' : 'neutral') as StatusTone,
            reasons: meters((m.get('deltaglider_auth_failures_total')?.samples ?? []).filter((s) => s.value > 0).map((s) => ({ name: s.labels.reason || 'unknown', value: s.value }))),
          }
        : null,
  };
}

/** The counters at one scrape. */
export interface Totals {
  at: number;
  requests: number;
  client: number;
  server: number;
  latencySum: number;
  latencyCount: number;
  hits: number;
  misses: number;
}

/** One point of the in-memory history: the change since the scrape before. */
export interface HistoryPoint {
  at: number;
  /** Seconds since the scrape before (0 for the first). */
  seconds: number;
  requests: number;
  /** Of `requests`: answered 4xx and 5xx. */
  client: number;
  server: number;
  latencyMs: number;
  hits: number;
  misses: number;
}

/** The newest history point and the totals the next one starts from. A counter that went down (a restart) counts zero. */
export function nextSnapshot(prev: Totals | null, m: Metrics, at: number): { point: HistoryPoint; totals: Totals } {
  const latency = histStats(m, 'deltaglider_http_request_duration_seconds');
  const byClass = (c: string) => (m.get('deltaglider_http_requests_total')?.samples ?? []).filter((s) => s.labels.status?.[0] === c).reduce((a, s) => a + s.value, 0);
  const totals: Totals = {
    at,
    requests: sumOf(m, 'deltaglider_http_requests_total'),
    client: byClass('4'),
    server: byClass('5'),
    latencySum: latency.sum,
    latencyCount: latency.count,
    hits: val(m, 'deltaglider_cache_hits_total'),
    misses: val(m, 'deltaglider_cache_misses_total'),
  };
  const delta = (k: Exclude<keyof Totals, 'at'>) => (prev ? Math.max(0, totals[k] - prev[k]) : 0);
  const count = prev ? totals.latencyCount - prev.latencyCount : 0;
  const latencyMs = prev && count > 0 ? ((totals.latencySum - prev.latencySum) / count) * 1000 : 0;
  const seconds = prev ? Math.max(0, (at - prev.at) / 1000) : 0;
  return { point: { at, seconds, requests: delta('requests'), client: delta('client'), server: delta('server'), latencyMs, hits: delta('hits'), misses: delta('misses') }, totals };
}

/** The most buckets the bar list shows; the rest are counted below it. */
export const MAX_BUCKET_BARS = 8;

/** "12.3% saved", "<0.1% saved", "None saved" or "Empty". */
function savedWords(original: number, stored: number): string {
  const s = summarizeScopeSavings(original, stored);
  if (s.empty) return 'Empty';
  if (s.savedBytes <= 0) return 'None saved';
  return s.pctOneDecimal > 0 ? `${s.pctOneDecimal.toFixed(1)}% saved` : '<0.1% saved';
}

/** Why the ring shows no savings; null when it shows some. The usage counters cannot tell deltas from whole objects, so it names no cause. */
function noSavingsReason(original: number, stored: number, savedBytes: number): string | null {
  if (original <= 0) return 'The buckets hold no objects yet.';
  if (savedBytes > 0) return null;
  return `Nothing saved yet: savings start when a bucket stores similar versions of a file, such as the releases of one build.${stored > original ? ' Until then the stored size can be a little above the original size.' : ''}`;
}

/** The footing of one bucket's figures: its running counter, else its newest scan, else nothing. */
interface Measure {
  logical: number;
  stored: number;
  objects: number;
}

/** What the savings figures need besides the usage rows. */
export interface UsageOptions {
  /** The time "scanned 22m ago" counts from. */
  now: number;
  /** The storage price in $ per GiB and month. */
  costRate: number;
  /** The buckets with compression off (their policy). */
  compressionOff: ReadonlySet<string>;
}

/** A bucket under this size is left out of "Left on the table": its estimate is noise. */
const OPPORTUNITY_MIN_BYTES = 1024 * 1024;

/** A money amount below one cent: it is not zero and it is not one cent. */
const UNDER_A_CENT = 'under $0.01';

/** "$1.50", "under $0.01" (a sub-cent amount is not zero). */
function dollars(v: number): string {
  return v > 0 && v < 0.01 ? UNDER_A_CENT : `$${v.toLocaleString('en-US', { minimumFractionDigits: 2, maximumFractionDigits: 2 })}`;
}

/** "+$1.50", "under $0.01", "$0.00": a gain never reads "+$0.00" and never "+under". */
function gain(v: number): string {
  return v < 0.01 ? dollars(v) : `+${dollars(v)}`;
}

/** The line above the Stop button: what scans and how many buckets wait. */
export function scanningText(head: string, waiting: number): string {
  return `Scanning ${head}${waiting > 0 ? `. ${waiting} more ${noun(waiting, 'bucket')} ${waiting === 1 ? 'waits' : 'wait'}` : ''}`;
}

/** The lead sentence of the savings caption when every bucket is scanned. */
export const COUNTER_LEAD = 'Each bucket size is its running counter, which every write updates and a scan checks against the backend';

/** "at $0.00524/GiB". */
function rateWords(rate: number): string {
  return `at $${Number(rate.toFixed(5))}/GiB`;
}

/**
 * The savings of all buckets (the ring and its figures) and one split bar per
 * bucket, largest original first. Each bar is its bucket's original size:
 * stored, then saved. The figures of a bucket are its running counter, the
 * one reading the Buckets page has: a scan reconciles the counter, and the
 * writes since keep it current, so an older scan never overrides it. The
 * scan only says when the counter was last checked. A counter no scan
 * reconciled is an estimate, and one that knows nothing adds nothing. `names`
 * are the buckets that exist (the S3 list, as the classic dashboard has
 * them): a bucket with no usage row is a bucket that is not scanned, not a
 * bucket that is not there. `scanning`: the buckets a scan runs on.
 */
export function usageFigures(names: readonly string[], list: readonly BucketUsage[], scanning: ReadonlySet<string>, { now, costRate, compressionOff }: UsageOptions) {
  const byName = new Map(list.map((b) => [b.bucket, b]));
  const rows = names.map((name) => {
    const u = byName.get(name);
    const counter = counterOf(u);
    const scan = u?.scan ?? null;
    const measure: Measure | null = counter
      ? { logical: counter.logical_bytes, stored: counter.stored_bytes, objects: counter.object_count }
      : scan && { logical: scan.logical_bytes, stored: scan.stored_bytes, objects: scan.object_count };
    const scannedAt = scan ? Date.parse(scan.scanned_at) : u?.last_scan_at ? u.last_scan_at * 1000 : NaN;
    return { name, scanned: scan !== null, measure, scannedAt: Number.isNaN(scannedAt) ? null : scannedAt, scanning: scanning.has(name) };
  });
  const measured = rows.flatMap((r) => (r.measure ? [r.measure] : []));
  const original = measured.reduce((a, m) => a + m.logical, 0);
  const stored = measured.reduce((a, m) => a + m.stored, 0);
  const objects = measured.reduce((a, m) => a + m.objects, 0);
  const all = summarizeScopeSavings(original, stored);
  const unscanned = rows.filter((r) => !r.scanned).length;
  const phase = rows.length === 0 ? ('none' as const) : unscanned === rows.length ? ('ready' as const) : ('measured' as const);
  const ago = (at: number) => relativeTime(at, { now });
  const bars: SplitBar[] = [...rows]
    .sort((a, b) => (b.measure?.logical ?? 0) - (a.measure?.logical ?? 0) || a.name.localeCompare(b.name))
    .map((r) => {
      const m = r.measure;
      if (!r.scanned) {
        return {
          name: r.name,
          parts: m ? [Math.min(m.stored, m.logical), Math.max(0, m.logical - m.stored)] : [0, 0],
          text: r.scanning ? 'Scanning…' : NOT_SCANNED,
          detail: m && m.logical > 0 ? `≈ ${formatBytes(m.stored)} stored of ${formatBytes(m.logical)}` : undefined,
        } satisfies SplitBar;
      }
      const empty = !m || m.logical <= 0;
      return {
        name: r.name,
        // Stored above the original fills the whole bar: nothing saved.
        parts: m ? [Math.min(m.stored, m.logical), Math.max(0, m.logical - m.stored)] : [0, 0],
        text: r.scanning ? 'Scanning…' : m ? savedWords(m.logical, m.stored) : 'Empty',
        detail: empty ? undefined : `${formatBytes(m.stored)} stored of ${formatBytes(m.logical)}${r.scannedAt === null ? '' : ` · scanned ${ago(r.scannedAt)}`}`,
      } satisfies SplitBar;
    });
  const scanTimes = rows.flatMap((r) => (r.scannedAt === null ? [] : [r.scannedAt]));
  const newest = scanTimes.length > 0 ? Math.max(...scanTimes) : null;
  const oldest = scanTimes.length > 0 ? Math.min(...scanTimes) : null;
  const best = rows.reduce<{ name: string; saved: number } | null>((top, r) => {
    const saved = r.measure ? summarizeScopeSavings(r.measure.logical, r.measure.stored).savedBytes : 0;
    return saved > (top?.saved ?? 0) ? { name: r.name, saved } : top;
  }, null);
  // The fleet's own ratio, applied to the buckets that do not compress.
  const fleetRatio = all.pctOneDecimal / 100;
  const off = rows
    .filter((r) => r.measure && compressionOff.has(r.name) && r.measure.logical > OPPORTUNITY_MIN_BYTES)
    .sort((a, b) => b.measure!.logical - a.measure!.logical)
    .map((r) => ({ name: r.name, logical: r.measure!.logical, monthly: monthlyCost(r.measure!.logical * fleetRatio, costRate) }));
  const reason = noSavingsReason(original, stored, all.savedBytes);
  return {
    phase,
    /** The buckets that exist. */
    buckets: rows.length,
    /** The buckets with no scan. */
    unscanned,
    /** The figures count a bucket by its counter that no scan reconciled: an estimate. */
    estimate: phase === 'measured' && unscanned > 0,
    /** When the buckets were last scanned; null when none was. */
    scans: newest === null ? null : `Newest scan ${ago(newest)}${oldest !== null && oldest !== newest ? `, oldest ${ago(oldest)}` : ''}`,
    /** The words of the button that scans the buckets with no scan; "Rescan all" once every bucket has one. */
    cta: unscanned > 0 ? scanCallToAction(unscanned, rows.length) : 'Rescan all',
    /** What the call to action scans: the buckets with no scan, else every bucket. */
    toScan: (unscanned > 0 ? rows.filter((r) => !r.scanned) : rows).map((r) => r.name),
    note: storedAboveOriginalNote(original, stored),
    /** The saved share, 0–1, for the ring. */
    share: reason ? 0 : all.pctOneDecimal / 100,
    /** Why nothing is saved yet; the ring then shows no share. */
    reason,
    total: {
      stored: formatBytes(stored),
      original: formatBytes(original),
      saved: formatBytes(all.savedBytes),
      share: reason ? NO_VALUE : all.pctOneDecimal > 0 ? `${all.pctOneDecimal.toFixed(1)}%` : '<0.1%',
      contents: `${fmtNum(objects)} ${noun(objects, 'object')} in ${fmtNum(rows.length)} ${noun(rows.length, 'bucket')}`,
      /** The saved bytes at the storage price. */
      monthly: `${dollars(monthlyCost(all.savedBytes, costRate))}/mo`,
    },
    /** The price the monthly figure counts at. */
    rate: rateWords(costRate),
    /** "releases saves the most: 1.9 MiB"; null when no bucket saves. */
    biggest: best ? biggestSaveSentence(best.name, formatBytes(best.saved)) : null,
    /** What the buckets with compression off would save at the fleet's ratio; null when none is worth a line. */
    opportunity: off.length > 0 ? { monthly: `${gain(off.reduce((a, r) => a + r.monthly, 0))}/mo`, rows: off.map((r) => ({ name: r.name, text: `${formatBytes(r.logical)} · est. ${gain(r.monthly)}/mo` })) } : null,
    bars: bars.slice(0, MAX_BUCKET_BARS),
    more: Math.max(0, bars.length - MAX_BUCKET_BARS),
  };
}

const DISK_LEVEL: Array<{ word: string; tone: StatusTone }> = [
  { word: '', tone: 'neutral' },
  { word: 'Low', tone: 'warn' },
  { word: 'High', tone: 'warn' },
  { word: 'Critical', tone: 'bad' },
];

/** The name of a disk role of `deltaglider_disk_*`. */
function diskRoleWords(role: string): string {
  if (role === 'data') return 'Data directory';
  if (role.startsWith('backend:')) return `Backend ${role.slice('backend:'.length)}`;
  return role;
}

function diskMeter(names: string[], label: string, used: number, total: number, level: number): Meter {
  const l = DISK_LEVEL[Math.min(3, Math.max(0, Math.round(level)))];
  const share = total > 0 ? Math.min(1, Math.max(0, used / total)) : 0;
  const size = `${formatBytes(used)} of ${formatBytes(total)}`;
  return {
    name: label,
    fullName: names.length > 1 ? names.join(', ') : undefined,
    value: share,
    text: l.word ? `${fmtPct(share)} · ${l.word}` : fmtPct(share),
    detail: names.length > 1 ? `${names.length} roles · ${size}` : size,
    tone: l.tone,
  };
}

/** One level bar per measured disk and the spool budget, from the disk monitor's gauges; roles on one disk share a bar named "Shared disk". None before its first measure. */
export function diskMeters(m: Metrics): Meter[] {
  const level = (role: string) => m.get('deltaglider_disk_level')?.samples.find((s) => s.labels.path_role === role)?.value ?? 0;
  const disks: Array<{ names: string[]; used: number; total: number; level: number }> = [];
  const add = (name: string, used: number, total: number, lvl: number) => {
    // Two roles with the same size and use are one disk (the monitor measures per device).
    const same = disks.find((d) => d.total === total && d.used === used);
    if (same) {
      same.names.push(name);
      same.level = Math.max(same.level, lvl);
    } else disks.push({ names: [name], used, total, level: lvl });
  };
  const spoolTotal = val(m, 'deltaglider_spool_dir_total_bytes');
  if (spoolTotal > 0) add('Spool', spoolTotal - val(m, 'deltaglider_spool_dir_free_bytes'), spoolTotal, level('spool'));
  const free = m.get('deltaglider_disk_free_bytes')?.samples ?? [];
  for (const t of m.get('deltaglider_disk_total_bytes')?.samples ?? []) {
    const role = t.labels.path_role ?? '';
    if (!role || t.value <= 0) continue;
    const f = free.find((s) => s.labels.path_role === role)?.value ?? 0;
    add(diskRoleWords(role), t.value - f, t.value, level(role));
  }
  // A disk of several roles gets a short name; the roles are in its full name.
  const shared = disks.filter((d) => d.names.length > 1);
  const out = disks.map((d) => diskMeter(d.names, d.names.length === 1 ? d.names[0] : shared.length > 1 ? `Shared disk ${shared.indexOf(d) + 1}` : 'Shared disk', d.used, d.total, d.level));
  const budget = val(m, 'deltaglider_spool_budget_bytes');
  if (budget > 0) out.push(diskMeter(['Spool budget'], 'Spool budget', val(m, 'deltaglider_spool_used_bytes'), budget, level('spool-budget')));
  return out;
}

/** History points before the trend lines start. */
export const WARM_UP_POINTS = 2;
/** The newest points the charts keep. */
export const MAX_HISTORY = 60;
/** The automatic refresh choices: the seconds between two scrapes, null = off. */
export const CADENCES = { '5s': 5, '30s': 30, off: null } as const;
export type Cadence = keyof typeof CADENCES;

/** "0.4/s", "12/s"; a rate that rounds to 0.0 but is not zero reads "<0.1/s". */
export function rateText(n: number): string {
  if (n > 0 && n < 0.05) return '<0.1/s';
  return `${n < 10 ? n.toFixed(1) : fmtNum(Math.round(n))}/s`;
}

/** The rate of a tile: zero is said in words, so it never sits as "0.0/s" next to a total. */
function rateTileValue(n: number): string {
  return n > 0 ? rateText(n) : 'None now';
}

/** The note under "Recent Activity" for the trend lines: how much history exists, never a window the data does not fill. */
function historyNote(window: string, points: number, sampleSeconds: number | null): string {
  if (sampleSeconds === null) return `${window} of data so far. Automatic refresh is off: each Refresh adds a sample`;
  const cadence = `sample every ${sampleSeconds} seconds while this tab is in view`;
  if (points >= MAX_HISTORY) return `The last ${window}, a ${cadence}`;
  return `${window} of data so far; the charts keep the last ${(MAX_HISTORY * sampleSeconds) / 60} min. A ${cadence}`;
}

/** Requests per second of one history point. */
export const perSecond = (n: number, p: HistoryPoint) => (p.seconds > 0 ? n / p.seconds : 0);

/** One live tile: the value of the window, or of the time since the proxy started while the window has none. */
interface LiveTile {
  title: string;
  value: string;
  tone: StatusTone;
  detail: string;
  spark: { values: number[]; summary: string; tone?: 'destructive' } | null;
}

/**
 * The live tiles. `sampleSeconds`: the seconds between two scrapes (null: automatic refresh is off). `idle`: no request since the proxy started, so no tile.
 * `warming`: too few samples for a trend, so the tiles show the figures since
 * the proxy started. `live`: the figures of the kept window, with trend lines.
 */
export function liveFigures(m: Metrics, history: HistoryPoint[], now: number, sampleSeconds: number | null) {
  const requests = sumOf(m, 'deltaglider_http_requests_total');
  const start = val(m, 'process_start_time_seconds');
  const uptime = uptimeText(start, now);
  if (requests === 0)
    return {
      state: 'idle' as const,
      note: `No requests since the proxy started${uptime ? ` ${uptime.replace(/ /g, '\u00A0')}\u00A0ago` : ''}. The live figures start with the first request.`,
      window: '',
      tiles: [] as LiveTile[],
    };

  const live = history.length >= WARM_UP_POINTS;
  const sum = (f: (p: HistoryPoint) => number) => history.reduce((a, p) => a + f(p), 0);
  const span = live ? Math.round((history[history.length - 1].at - history[0].at) / 1000) : 0;
  const window = span >= 60 ? `${Math.round(span / 60)} min` : `${span} s`;
  const inWindow = `in the last ${window}`;
  const sinceStart = 'since the proxy started';

  // Requests: the newest rate, or the average since the start.
  const uptimeSeconds = start > 0 ? Math.max(1, now / 1000 - start) : 0;
  const newest = history[history.length - 1];
  const rates = history.map((p) => perSecond(p.requests, p));
  const rate: LiveTile = live
    ? { title: 'Requests', value: rateTileValue(perSecond(newest.requests, newest)), tone: 'neutral', detail: `${fmtNum(requests)} ${sinceStart}`, spark: { values: rates, summary: `Requests per second ${range(rates, (n) => n.toFixed(1))}` } }
    : uptimeSeconds > 0
      ? { title: 'Requests', value: rateTileValue(requests / uptimeSeconds), tone: 'neutral', detail: `Average of ${fmtNum(requests)} ${noun(requests, 'request')} ${sinceStart}`, spark: null }
      : { title: 'Requests', value: fmtNum(requests), tone: 'neutral', detail: `Requests ${sinceStart}`, spark: null };

  // The other tiles: the window when it has data, else the time since the start.
  const winRequests = sum((p) => p.requests);
  const useWindow = live && winRequests > 0;
  const scope = useWindow ? inWindow : sinceStart;

  const total = histStats(m, 'deltaglider_http_request_duration_seconds');
  const latencyMs = useWindow ? sum((p) => p.latencyMs * p.requests) / winRequests : total.avg * 1000;
  const latencies = history.map((p) => p.latencyMs);
  const latency: LiveTile = {
    title: 'Average Latency',
    value: latencyMs > 0 ? `${latencyMs.toFixed(1)} ms` : NO_VALUE,
    tone: 'neutral',
    detail: `Of the requests ${scope}`,
    spark: live ? { values: latencies, summary: `Average latency ${range(latencies, (n) => `${n.toFixed(1)} ms`)}` } : null,
  };

  const errors = useWindow ? sum((p) => p.server) : (m.get('deltaglider_http_requests_total')?.samples ?? []).filter((s) => s.labels.status?.[0] === '5').reduce((a, s) => a + s.value, 0);
  const of = useWindow ? winRequests : requests;
  const serverErrors = history.map((p) => p.server);
  const errorTile: LiveTile = {
    title: 'Server Errors',
    value: fmtPct(errors / of),
    tone: severityTone(serverErrorSeverity(errors, of)),
    detail: `${fmtNum(errors)} of ${fmtNum(of)} ${noun(of, 'request')} ${scope}`,
    spark: live ? { values: serverErrors, summary: `Server errors per sample ${range(serverErrors, fmtNum)}`, tone: 'destructive' } : null,
  };

  const winLookups = sum((p) => p.hits + p.misses);
  const cacheWindow = live && winLookups > 0;
  const hits = cacheWindow ? sum((p) => p.hits) : val(m, 'deltaglider_cache_hits_total');
  const lookups = cacheWindow ? winLookups : hits + val(m, 'deltaglider_cache_misses_total');
  const hitsLine = history.map((p) => p.hits);
  const cache: LiveTile = {
    title: 'Cache Hit Rate',
    value: lookups > 0 ? fmtPct(hits / lookups) : 'No lookups',
    tone: lookups > 0 ? severityTone(cacheMissSeverity(1 - hits / lookups, lookups)) : 'neutral',
    detail: lookups > 0 ? `${fmtNum(hits)} ${noun(hits, 'hit')} of ${fmtNum(lookups)} ${noun(lookups, 'lookup')} ${cacheWindow ? inWindow : sinceStart}` : 'The reference cache serves the deltas',
    spark: live ? { values: hitsLine, summary: `Cache hits per sample ${range(hitsLine, fmtNum)}` } : null,
  };

  return {
    state: live ? ('live' as const) : ('warming' as const),
    note: live
      ? historyNote(window, history.length, sampleSeconds)
      : sampleSeconds !== null
        ? 'Collecting data: the trend lines start in a few seconds. Until then each tile shows the figure since the proxy started.'
        : 'Automatic refresh is off: each Refresh adds a sample. Until there are two, each tile shows the figure since the proxy started.',
    window,
    tiles: [rate, latency, errorTile, cache],
  };
}

function range(values: number[], fmt: (n: number) => string): string {
  return `from ${fmt(Math.min(...values))} to ${fmt(Math.max(...values))}`;
}

/** Histogram columns of a `_bucket` series, or none when nothing was measured. */
function histogramColumns(m: Metrics, name: string, fmt: (bound: number) => string): Column[] {
  return histStats(m, name).count > 0 ? histogramBars(m, name, fmt).map((b) => ({ label: b.range, value: b.count })) : [];
}
