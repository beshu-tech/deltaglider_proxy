import { describe, expect, test } from 'vitest';
import { parsePrometheus } from '../components/dashboard/prometheus';
import { NO_VALUE } from '../kit/logic';
import { dashboardFigures, nextSnapshot, uptimeText, usageFigures } from '../next/dashboardView';
import { METRICS_FIXTURE } from '../test/metrics';
import { usageScan } from '../test/usage';
import type { BucketUsage } from '../adminApi';

const m = parsePrometheus(METRICS_FIXTURE);

describe('dashboard figures', () => {
  test('requests: total, average latency, the 5xx share with its tone, and 4xx apart', () => {
    const f = dashboardFigures(m, { now: 0, version: undefined });
    expect(f.requests).toMatchObject({ total: '500', latency: '12.5 ms', errorRate: '2.0%', errorTone: 'warn', errors: '10 of 500 requests', clientErrors: '40' });
    expect(f.statuses.map((s) => [s.name, s.text])).toEqual([['2xx', '450'], ['4xx', '40'], ['5xx', '10']]);
    expect(f.operations.map((s) => [s.name, s.value])).toEqual([['GetObject', 310], ['PutObject', 150], ['HeadObject', 40]]);
    expect(f.latency.map((s) => s.name)).toEqual(['<5 ms', '5–10 ms', '10–25 ms', '≥25 ms']);
  });

  test('cache, codec, sizes and authentication', () => {
    const f = dashboardFigures(m, { now: 0, version: undefined });
    expect(f.cache).toMatchObject({ utilization: '50.0%', utilizationTone: 'neutral', used: '50.0 MiB of 100.0 MiB', hitRate: '75.0%', hitTone: 'warn', lookups: '75 hits · 25 misses', entries: '12', perEntry: '4.2 MiB average per entry' });
    expect(f.codec).toMatchObject({ encode: '25.0 ms', encodes: '20 encodes', decode: '2.0 ms', decodes: '30 decodes', compression: '20.0%', slots: '4', slotsTone: 'neutral' });
    expect(f.decisions.map((d) => d.name)).toEqual(['delta', 'passthrough', 'reference']);
    expect(f.compression.map((d) => [d.name, d.value])).toEqual([['<10%', 5], ['10–50%', 15]]);
    expect(f.sizes).toEqual({ upload: '100.0 KiB', uploads: '20 uploads', download: '256.0 KiB', downloads: '4 downloads' });
    expect(f.auth).toEqual({ accepted: '48', rejected: '2', rejectedTone: 'bad', reasons: [{ name: 'bad_signature', value: 2, text: '2' }] });
    expect(f.memory).toBe('256.0 MiB');
  });

  test('an empty scrape shows no value instead of zeros that read as facts', () => {
    const f = dashboardFigures(parsePrometheus(''), { now: 0, version: undefined });
    expect(f.requests).toMatchObject({ total: '0', latency: NO_VALUE, errorRate: NO_VALUE, errorTone: 'neutral', errors: null });
    expect(f.memory).toBe(NO_VALUE);
    expect(f.cache).toMatchObject({ hitRate: NO_VALUE, hitTone: 'neutral', hitHint: 'No lookups since the proxy started', perEntry: 'Cache disabled' });
    expect(f.codec).toMatchObject({ encode: NO_VALUE, decode: NO_VALUE, compression: NO_VALUE, slotsTone: 'bad' });
    expect(f.sizes.upload).toBe(NO_VALUE);
    expect([f.statuses, f.operations, f.latency, f.decisions, f.compression]).toEqual([[], [], [], [], []]);
    expect(f.auth).toBeNull();
    expect(f.caption).toBe('');
  });

  test('the caption: the version from the session, the backend and the uptime', () => {
    const start = 1_000_000;
    const text = `deltaglider_build_info{version="1.0.0",backend_type="mixed"} 1\nprocess_start_time_seconds ${start}\n`;
    expect(dashboardFigures(parsePrometheus(text), { now: (start + 3 * 3600 + 120) * 1000, version: '2.3.3' }).caption).toBe('Version 2.3.3 · mixed backends · up 3h 2m');
    expect(dashboardFigures(m, { now: 0, version: undefined }).caption).toBe('Version 9.9.9 · filesystem storage');
  });

  test('uptime in the largest units', () => {
    expect(uptimeText(100, 100_000 + 45_000)).toBe('45s');
    expect(uptimeText(100, 100_000 + 600_000)).toBe('10m');
    expect(uptimeText(100, 100_000 + 90_061_000)).toBe('25h 1m');
    expect(uptimeText(0, 5)).toBeNull();
  });
});

describe('the in-memory history', () => {
  test('a point holds the change since the scrape before; the first has no change', () => {
    const first = nextSnapshot(null, m, 1000);
    expect(first.point).toMatchObject({ requests: 0, latencyMs: 0, hits: 0, misses: 0 });
    const later = parsePrometheus(
      METRICS_FIXTURE.replace('status="200"} 300', 'status="200"} 320')
        .replace('_sum{operation="GetObject"} 6.25', '_sum{operation="GetObject"} 6.45')
        .replace('_count{operation="GetObject"} 500', '_count{operation="GetObject"} 520')
        .replace('cache_hits_total 75', 'cache_hits_total 80'),
    );
    const second = nextSnapshot(first.totals, later, 6000);
    expect(second.point.requests).toBe(20);
    expect(second.point.latencyMs).toBeCloseTo(10);
    expect(second.point).toMatchObject({ at: 6000, hits: 5, misses: 0 });
    // A restart resets the counters: no negative change.
    expect(nextSnapshot(second.totals, parsePrometheus(''), 7000).point).toMatchObject({ requests: 0, hits: 0 });
  });
});

describe('storage savings from the usage counters', () => {
  const bucket = (name: string, logical: number, stored: number): BucketUsage => ({
    bucket: name, object_count: 1, logical_bytes: logical, stored_bytes: stored, savings_percentage: null, last_scan_at: null, never_scanned: true, scan: usageScan(), running: null,
  });

  test('the total and one meter per bucket, most saved first; an empty bucket shows no share', () => {
    const f = usageFigures([bucket('small', 1024, 512), bucket('big', 4096, 1024), bucket('empty', 0, 0)]);
    expect(f.total).toEqual({ stored: '1.5 KiB', original: '5.0 KiB', saved: '3.5 KiB', share: '70.0%' });
    expect(f.buckets.map((b) => [b.name, b.value, b.text, b.detail])).toEqual([
      ['big', 75, '75.0%', '1.0 KiB stored of 4.0 KiB'],
      ['small', 50, '50.0%', '512 B stored of 1.0 KiB'],
      ['empty', 0, NO_VALUE, 'Empty'],
    ]);
  });

  test('Stored above Original says why: the reference files count in Stored (R2-32)', () => {
    expect(usageFigures([bucket('refs', 1000, 1300)]).note).toMatch(/reference files/);
    expect(usageFigures([bucket('plain', 1000, 800)]).note).toBeNull();
    expect(usageFigures([bucket('empty', 0, 0)]).note).toBeNull();
  });

  test('no buckets: no share', () => {
    expect(usageFigures([]).total.share).toBe(NO_VALUE);
  });
});

test('the backend type never claims one backend: it names the storage', async () => {
  const { backendTypeWords } = await import('../backendTypeWords');
  expect(backendTypeWords('s3')).toBe('S3 storage');
  expect(backendTypeWords('filesystem')).toBe('filesystem storage');
  expect(backendTypeWords('mixed')).toBe('mixed backends');
});
