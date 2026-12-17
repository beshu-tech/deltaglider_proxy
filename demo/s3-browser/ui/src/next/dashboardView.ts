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
import { storedAboveOriginalNote, summarizeScopeSavings } from '../savings';
import { cacheMissSeverity, serverErrorSeverity } from '../statusTone';
import { cacheEntrySubtitle, formatBytes, noun } from '../utils';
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

/**
 * The savings of all buckets (the ring and its figures) and one split bar per
 * bucket, largest original first: stored, then saved. From the running counters.
 */
export function usageFigures(list: BucketUsage[]) {
  const original = list.reduce((a, b) => a + b.logical_bytes, 0);
  const stored = list.reduce((a, b) => a + b.stored_bytes, 0);
  const objects = list.reduce((a, b) => a + b.object_count, 0);
  const all = summarizeScopeSavings(original, stored);
  const bars: SplitBar[] = [...list]
    .sort((a, b) => b.logical_bytes - a.logical_bytes || a.bucket.localeCompare(b.bucket))
    .map((b) => {
      const s = summarizeScopeSavings(b.logical_bytes, b.stored_bytes);
      return {
        name: b.bucket,
        parts: [b.stored_bytes, Math.max(0, b.logical_bytes - b.stored_bytes)],
        text: s.empty ? 'Empty' : `${s.pctOneDecimal.toFixed(1)}% saved`,
        detail: s.empty ? undefined : `${formatBytes(b.stored_bytes)} stored of ${formatBytes(b.logical_bytes)}`,
      } satisfies SplitBar;
    });
  return {
    note: storedAboveOriginalNote(original, stored),
    /** The saved share, 0–1, for the ring. */
    share: all.empty ? 0 : all.pctOneDecimal / 100,
    total: {
      stored: formatBytes(stored),
      original: formatBytes(original),
      saved: formatBytes(all.savedBytes),
      share: all.empty ? NO_VALUE : `${all.pctOneDecimal.toFixed(1)}%`,
      contents: `${fmtNum(objects)} ${noun(objects, 'object')} in ${fmtNum(list.length)} ${noun(list.length, 'bucket')}`,
    },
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

function diskMeter(name: string, used: number, total: number, level: number): Meter {
  const l = DISK_LEVEL[Math.min(3, Math.max(0, Math.round(level)))];
  const share = total > 0 ? Math.min(1, Math.max(0, used / total)) : 0;
  return {
    name,
    value: share,
    text: l.word ? `${fmtPct(share)} · ${l.word}` : fmtPct(share),
    detail: `${formatBytes(used)} of ${formatBytes(total)}`,
    tone: l.tone,
  };
}

/** One level bar per measured disk and the spool budget, from the disk monitor's gauges; roles on one disk share a bar. None before its first measure. */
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
  const out = disks.map((d) => diskMeter(d.names.join(', '), d.used, d.total, d.level));
  const budget = val(m, 'deltaglider_spool_budget_bytes');
  if (budget > 0) out.push(diskMeter('Spool budget', val(m, 'deltaglider_spool_used_bytes'), budget, level('spool-budget')));
  return out;
}

/** The figures of the live tiles from the kept history: the newest value and the line of each. */
export function tileFigures(history: HistoryPoint[]) {
  const last = history[history.length - 1];
  const rate = (p: HistoryPoint) => (p.seconds > 0 ? p.requests / p.seconds : 0);
  const rates = history.map(rate);
  const lookups = history.reduce((a, p) => a + p.hits + p.misses, 0);
  const hits = history.reduce((a, p) => a + p.hits, 0);
  const span = history.length > 1 ? Math.round((history[history.length - 1].at - history[0].at) / 1000) : 0;
  const window = span >= 60 ? `${Math.round(span / 60)} min` : `${span} s`;
  return {
    window,
    rate: last ? `${rate(last) < 10 ? rate(last).toFixed(1) : fmtNum(Math.round(rate(last)))}/s` : NO_VALUE,
    rates,
    latency: last && last.requests > 0 ? `${last.latencyMs.toFixed(1)} ms` : NO_VALUE,
    latencies: history.map((p) => p.latencyMs),
    serverErrors: history.map((p) => p.server),
    windowErrors: history.reduce((a, p) => a + p.server, 0),
    windowRequests: history.reduce((a, p) => a + p.requests, 0),
    hitRate: lookups > 0 ? hits / lookups : null,
    hitsInWindow: `${fmtNum(hits)} ${noun(hits, 'hit')} of ${fmtNum(lookups)} ${noun(lookups, 'lookup')}`,
  };
}

/** Histogram columns of a `_bucket` series, or none when nothing was measured. */
function histogramColumns(m: Metrics, name: string, fmt: (bound: number) => string): Column[] {
  return histStats(m, name).count > 0 ? histogramBars(m, name, fmt).map((b) => ({ label: b.range, value: b.count })) : [];
}
