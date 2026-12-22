import { describe, expect, test } from 'vitest';
import { parsePrometheus } from '../components/dashboard/prometheus';
import { NO_VALUE } from '../kit/logic';
import { dashboardFigures, diskMeters, scanningText, MAX_BUCKET_BARS, MAX_HISTORY, liveFigures, nextSnapshot, rateText, uptimeText, usageFigures, type HistoryPoint, type UsageOptions } from '../next/dashboardView';
import { bucketRows, savingsOf, sizeText } from '../next/bucketsView';
import { DEFAULT_COST_RATE } from '../savings';
import { ringShare, stackSeries } from '../kit/chartLogic';
import { METRICS_FIXTURE } from '../test/metrics';
import { usageScan } from '../test/usage';
import type { BucketUsage } from '../adminApi';

const m = parsePrometheus(METRICS_FIXTURE);
const OPTS: UsageOptions = { now: Date.parse('2026-12-01T01:00:00Z'), costRate: DEFAULT_COST_RATE, compressionOff: new Set() };

describe('dashboard figures', () => {
  test('requests: total, average latency, the 5xx share with its tone, and 4xx apart', () => {
    const f = dashboardFigures(m, { now: 0, version: undefined });
    expect(f.requests).toMatchObject({ total: '500', latency: '12.5 ms', errorRate: '2.0%', errorTone: 'warn', errors: '10 of 500 requests', clientErrors: '40' });
    expect(f.statuses.map((s) => [s.name, s.text])).toEqual([['2xx', '450'], ['4xx', '40'], ['5xx', '10']]);
    expect(f.operations.map((s) => [s.name, s.value])).toEqual([['GetObject', 310], ['PutObject', 150], ['HeadObject', 40]]);
    expect(f.latency.map((s) => s.label)).toEqual(['<5 ms', '5–10 ms', '10–25 ms', '≥25 ms']);
  });

  test('cache, codec, sizes and authentication', () => {
    const f = dashboardFigures(m, { now: 0, version: undefined });
    expect(f.cache).toMatchObject({ utilization: '50.0%', utilizationTone: 'neutral', used: '50.0 MiB of 100.0 MiB', hitRate: '75.0%', hitTone: 'warn', lookups: '75 hits · 25 misses', entries: '12', perEntry: '4.2 MiB average per entry' });
    expect(f.codec).toMatchObject({ encode: '25.0 ms', encodes: '20 encodes', decode: '2.0 ms', decodes: '30 decodes', compression: '20.0%', slots: '4', slotsTone: 'neutral' });
    expect(f.decisions.map((d) => d.name)).toEqual(['delta', 'passthrough', 'reference']);
    expect(f.compression.map((d) => [d.label, d.value])).toEqual([['<10%', 5], ['10–50%', 15]]);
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
    expect([f.statuses, f.operations, f.latency, f.decisions, f.compression, f.disks]).toEqual([[], [], [], [], [], []]);
    expect(f.auth).toBeNull();
    expect(f.caption).toBe('');
  });

  test('the caption: the version from the session, the backend and the uptime', () => {
    const start = 1_000_000;
    const text = `deltaglider_build_info{version="1.0.0",backend_type="mixed"} 1\nprocess_start_time_seconds ${start}\n`;
    expect(dashboardFigures(parsePrometheus(text), { now: (start + 3 * 3600 + 120) * 1000, version: '2.3.3' }).caption).toBe('Version 2.3.3 · mixed backends · up 3h 2m');
    expect(dashboardFigures(m, { now: 0, version: undefined }).caption).toBe('Version 9.9.9 · filesystem storage · peak memory 256.0 MiB');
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
    expect(first.point).toMatchObject({ seconds: 0, requests: 0, client: 0, server: 0, latencyMs: 0, hits: 0, misses: 0 });
    const later = parsePrometheus(
      METRICS_FIXTURE.replace('status="200"} 300', 'status="200"} 320')
        .replace('_sum{operation="GetObject"} 6.25', '_sum{operation="GetObject"} 6.45')
        .replace('_count{operation="GetObject"} 500', '_count{operation="GetObject"} 520')
        .replace('cache_hits_total 75', 'cache_hits_total 80')
        .replace('status="404"} 40', 'status="404"} 43')
        .replace('status="503"} 10', 'status="503"} 11'),
    );
    const second = nextSnapshot(first.totals, later, 6000);
    // 20 more 200s, 3 more 404s, 1 more 503.
    expect(second.point).toMatchObject({ seconds: 5, requests: 24, client: 3, server: 1 });
    expect(second.point.latencyMs).toBeCloseTo(10);

    expect(second.point).toMatchObject({ at: 6000, hits: 5, misses: 0 });
    // A restart resets the counters: no negative change.
    expect(nextSnapshot(second.totals, parsePrometheus(''), 7000).point).toMatchObject({ requests: 0, hits: 0 });
  });
});

describe('storage savings from the scans and the usage counters', () => {
  /** A scanned bucket: its newest scan holds the figures. */
  const bucket = (name: string, logical: number, stored: number): BucketUsage => ({
    bucket: name, object_count: 1, logical_bytes: logical, stored_bytes: stored, savings_percentage: null, last_scan_at: 1, never_scanned: false,
    scan: usageScan({ object_count: 1, logical_bytes: logical, stored_bytes: stored }), running: null,
  });
  /** A bucket with a running counter and no scan. */
  const counted = (name: string, logical: number, stored: number): BucketUsage => ({ ...bucket(name, logical, stored), last_scan_at: null, never_scanned: true, scan: null });
  const NOW = Date.parse('2026-12-01T01:00:00Z');
  const figures = (list: BucketUsage[], scanning: string[] = [], over: Partial<UsageOptions> = {}) => usageFigures(list.map((b) => b.bucket), list, new Set(scanning), { now: NOW, costRate: DEFAULT_COST_RATE, compressionOff: new Set(), ...over });

  test('the ring share, the totals and one split bar per bucket, largest original first', () => {
    const f = figures([bucket('small', 1024, 512), bucket('big', 4096, 1024), bucket('empty', 0, 0)]);
    expect(f.share).toBeCloseTo(0.7);
    expect(f.total).toEqual({ stored: '1.5 KiB', original: '5.0 KiB', saved: '3.5 KiB', share: '70.0%', contents: '3 objects in 3 buckets', monthly: 'under $0.01/mo' });
    expect(f.bars.map((b) => [b.name, b.parts, b.text, b.detail])).toEqual([
      ['big', [1024, 3072], '75.0% saved', '1.0 KiB stored of 4.0 KiB · scanned 59m ago'],
      ['small', [512, 512], '50.0% saved', '512 B stored of 1.0 KiB · scanned 59m ago'],
      ['empty', [0, 0], 'Empty', undefined],
    ]);
    expect([f.more, f.reason, f.phase, f.unscanned, f.estimate]).toEqual([0, null, 'measured', 0, false]);
  });

  test('stored above original: the bar is all stored, the saved part zero, never negative', () => {
    const f = figures([bucket('refs', 1000, 1300)]);
    expect([f.bars[0].parts, f.bars[0].text]).toEqual([[1000, 0], 'None saved']);
    expect([f.share, f.total.share]).toEqual([0, NO_VALUE]);
    expect(f.reason).toMatch(/a little above the original size\.$/);
  });

  test('no savings: the ring has no share and says why; a tiny one is not 0.0%', () => {
    expect(figures([bucket('plain', 1000, 1000)]).reason).toBe('Nothing saved yet: savings start when a bucket stores similar versions of a file, such as the releases of one build.');
    expect(figures([bucket('none', 0, 0)]).reason).toMatch(/no objects yet/);
    const tiny = figures([bucket('tiny', 100_000, 99_990)]);
    expect([tiny.reason, tiny.total.share, tiny.bars[0].text]).toEqual([null, '<0.1%', '<0.1% saved']);
  });

  test('the bars stop at MAX_BUCKET_BARS and count the rest', () => {
    const many = Array.from({ length: MAX_BUCKET_BARS + 3 }, (_, i) => bucket(`b${String(i).padStart(2, '0')}`, 100 * (i + 1), 10));
    const f = figures(many);
    expect(f.bars).toHaveLength(MAX_BUCKET_BARS);
    expect(f.bars[0].name).toBe(`b${MAX_BUCKET_BARS + 2}`);
    expect(f.more).toBe(3);
  });

  test('Stored above Original says why: the reference files count in Stored (R2-32)', () => {
    expect(figures([bucket('refs', 1000, 1300)]).note).toMatch(/reference files/);
    expect(figures([bucket('plain', 1000, 800)]).note).toBeNull();
    expect(figures([bucket('empty', 0, 0)]).note).toBeNull();
  });

  test('no buckets: no share, nothing to scan', () => {
    const f = figures([]);
    expect([f.total.share, f.share, f.bars, f.reason, f.phase, f.total.contents]).toEqual([NO_VALUE, 0, [], 'The buckets hold no objects yet.', 'none', '0 objects in 0 buckets']);
  });

  test('buckets with no scan: ready to measure, one "not scanned" row per bucket, never "no buckets" or "empty"', () => {
    // `releases` has a counter that reads zero (never scanned): unknown, not empty. `db-archive` has no row at all.
    const f = usageFigures(['releases', 'db-archive'], [counted('releases', 0, 0)], new Set(), OPTS);
    expect([f.phase, f.unscanned, f.cta, f.estimate]).toEqual(['ready', 2, 'Scan all buckets', false]);
    expect(f.bars.map((b) => [b.name, b.text, b.detail])).toEqual([
      ['db-archive', 'Not scanned', undefined],
      ['releases', 'Not scanned', undefined],
    ]);
  });

  test('one bucket: the call to action names the bucket', () => {
    expect(usageFigures(['releases'], [], new Set(), OPTS).cta).toBe('Scan the bucket');
  });

  test('some buckets scanned: the figures count, the rest are an estimate from their counters, and the call to action counts them', () => {
    const f = usageFigures(['a', 'b', 'c'], [bucket('a', 1000, 250), counted('b', 2000, 1000)], new Set(), OPTS);
    expect([f.phase, f.unscanned, f.cta, f.estimate, f.toScan]).toEqual(['measured', 2, 'Scan 2 more buckets', true, ['b', 'c']]);
    expect(f.total).toMatchObject({ original: '2.9 KiB', stored: '1.2 KiB' });
    expect(f.bars.map((b) => [b.name, b.text, b.detail])).toEqual([
      ['b', 'Not scanned', '≈ 1000 B stored of 2.0 KiB'],
      ['a', '75.0% saved', '250 B stored of 1000 B · scanned 59m ago'],
      ['c', 'Not scanned', undefined],
    ]);
  });

  /** The counter of db-archive after 305 writes since its scan found one object. */
  const stale = (): BucketUsage => ({
    ...bucket('db-archive', 3072, 2958), object_count: 305, logical_bytes: 1_000_000, stored_bytes: 340_000,
    scan: usageScan({ object_count: 1, logical_bytes: 2958, stored_bytes: 3072, scanned_at: '2026-12-01T00:38:00Z' }),
  });

  test('the figures are the running counter, never an older scan: the bucket page and the Dashboard agree (UX r5 #1)', () => {
    const list = [stale(), bucket('releases', 6000, 2000)];
    const f = figures(list);
    expect(f.bars.map((b) => [b.name, b.text, b.detail])).toEqual([
      ['db-archive', '66.0% saved', '332.0 KiB stored of 976.6 KiB · scanned 22m ago'],
      ['releases', '66.6% saved', '2.0 KiB stored of 5.9 KiB · scanned 59m ago'],
    ]);
    expect(f.total.contents).toBe('306 objects in 2 buckets');
    // One reading: each bar says what the bucket page says for the same row.
    for (const row of bucketRows(list.map((b) => ({ name: b.bucket })), undefined, list)) {
      const bar = f.bars.find((b) => b.name === row.name)!;
      expect(savingsOf(row)).not.toBeNull();
      // The page rounds to a whole percent, the bar keeps one decimal: the same figure.
      expect(Math.abs(parseFloat(bar.text) - parseFloat(savingsOf(row)!))).toBeLessThan(1);
      expect(bar.detail).toContain(sizeText(row.usage).replace('≈ ', ''));
    }
  });

  test('the scan age is said once for the whole: the newest, and the oldest when they differ', () => {
    expect(figures([stale(), bucket('releases', 6000, 2000)]).scans).toBe('Newest scan 22m ago, oldest 59m ago');
    expect(figures([stale()]).scans).toBe('Newest scan 22m ago');
    expect(figures([counted('a', 10, 5)]).scans).toBeNull();
  });

  test('cost, the bucket that saves the most, and the buckets with compression off (UX r5 #11)', () => {
    const gib = 1024 ** 3;
    const list = [bucket('big', 100 * gib, 25 * gib), bucket('plain', 20 * gib, 20 * gib), bucket('tiny', 1000, 1000)];
    const f = figures(list, [], { costRate: 0.02, compressionOff: new Set(['plain', 'tiny']) });
    expect(f.total.monthly).toBe('$1.50/mo');
    expect(f.rate).toBe('at $0.02/GiB');
    expect(f.biggest).toBe('big saves the most: 75.0 GiB');
    // plain holds 20 GiB at the fleet ratio of 75/120: 12.5 GiB at $0.02; tiny is under 1 MiB.
    expect(f.opportunity).toEqual({ monthly: '+$0.25/mo', rows: [{ name: 'plain', text: '20.0 GiB · est. +$0.25/mo' }] });
    expect(figures(list, [], { costRate: 0 }).total.monthly).toBe('$0.00/mo');
    expect(figures([bucket('a', 1, 1)], [], {}).biggest).toBeNull();
    expect(figures(list).opportunity).toBeNull();
  });

  test('a cost under one cent reads "under $0.01/mo", never $0.00 or "<$0.01"', () => {
    expect(figures([bucket('a', 3_000_000, 1_000_000)]).total.monthly).toBe('under $0.01/mo');
  });

  test('a gain under one cent says so in words: never "+$0.00"', () => {
    // 2 MiB with compression off, at the fleet ratio of 1/3: about $0.00002 a month.
    const f = figures([bucket('a', 3_000_000, 1_000_000), bucket('plain', 2_000_000, 2_000_000)], [], { compressionOff: new Set(['plain']) });
    expect(f.opportunity).toEqual({ monthly: 'under $0.01/mo', rows: [{ name: 'plain', text: '1.9 MiB · est. under $0.01/mo' }] });
    expect(JSON.stringify(f)).not.toMatch(/\+\$0\.00|<\$0\.01/);
  });

  test('a bucket that a scan runs on says so', () => {
    const f = usageFigures(['a', 'b'], [bucket('a', 1000, 250)], new Set(['b']), OPTS);
    expect(f.bars.find((b) => b.name === 'b')?.text).toBe('Scanning…');
  });

  test('every bucket scanned: the call to action is Rescan all', () => {
    const f = usageFigures(['a'], [bucket('a', 1000, 250)], new Set(), OPTS);
    expect([f.unscanned, f.cta, f.toScan]).toEqual([0, 'Rescan all', ['a']]);
  });
});

test('the scan line agrees with the number of buckets that wait', () => {
  expect(scanningText('releases', 0)).toBe('Scanning releases');
  expect(scanningText('releases', 1)).toBe('Scanning releases. 1 more bucket waits');
  expect(scanningText('releases', 3)).toBe('Scanning releases. 3 more buckets wait');
});

test('the backend type never claims one backend: it names the storage', async () => {
  const { backendTypeWords } = await import('../backendTypeWords');
  expect(backendTypeWords('s3')).toBe('S3 storage');
  expect(backendTypeWords('filesystem')).toBe('filesystem storage');
  expect(backendTypeWords('mixed')).toBe('mixed backends');
});

describe('disks and live tiles', () => {
  test('one level bar per disk: used share, the level in words, the tone by level', () => {
    const text = [
      'deltaglider_spool_dir_total_bytes 1000',
      'deltaglider_spool_dir_free_bytes 250',
      'deltaglider_spool_budget_bytes 400',
      'deltaglider_spool_used_bytes 100',
      'deltaglider_disk_total_bytes{path_role="data"} 2000',
      'deltaglider_disk_free_bytes{path_role="data"} 100',
      'deltaglider_disk_total_bytes{path_role="backend:local-disk"} 4000',
      'deltaglider_disk_free_bytes{path_role="backend:local-disk"} 3000',
      'deltaglider_disk_level{path_role="spool"} 1',
      'deltaglider_disk_level{path_role="data"} 3',
      '',
    ].join('\n');
    expect(diskMeters(parsePrometheus(text)).map((d) => [d.name, d.value, d.text, d.detail, d.tone])).toEqual([
      ['Spool', 0.75, '75.0% · Low', '750 B of 1000 B', 'warn'],
      ['Data directory', 0.95, '95.0% · Critical', '1.9 KiB of 2.0 KiB', 'bad'],
      ['Backend local-disk', 0.25, '25.0%', '1000 B of 3.9 KiB', 'neutral'],
      ['Spool budget', 0.25, '25.0%', '100 B of 400 B', 'neutral'],
    ]);
  });

  test('roles on one disk share one bar, at the highest level of them', () => {
    const text = [
      'deltaglider_spool_dir_total_bytes 1000',
      'deltaglider_spool_dir_free_bytes 100',
      'deltaglider_disk_total_bytes{path_role="data"} 1000',
      'deltaglider_disk_free_bytes{path_role="data"} 100',
      'deltaglider_disk_level{path_role="data"} 2',
      '',
    ].join('\n');
    expect(diskMeters(parsePrometheus(text)).map((d) => [d.name, d.fullName, d.detail, d.text])).toEqual([['Shared disk', 'Spool, Data directory', '2 roles · 900 B of 1000 B', '90.0% · High']]);
  });

  test('two shared disks are numbered; a disk of one role keeps its name', () => {
    const text = [
      'deltaglider_spool_dir_total_bytes 1000',
      'deltaglider_spool_dir_free_bytes 100',
      'deltaglider_disk_total_bytes{path_role="data"} 1000',
      'deltaglider_disk_free_bytes{path_role="data"} 100',
      'deltaglider_disk_total_bytes{path_role="backend:a"} 5000',
      'deltaglider_disk_free_bytes{path_role="backend:a"} 1000',
      'deltaglider_disk_total_bytes{path_role="backend:b"} 5000',
      'deltaglider_disk_free_bytes{path_role="backend:b"} 1000',
      'deltaglider_disk_total_bytes{path_role="backend:c"} 9000',
      'deltaglider_disk_free_bytes{path_role="backend:c"} 1000',
      '',
    ].join('\n');
    expect(diskMeters(parsePrometheus(text)).map((d) => [d.name, d.fullName])).toEqual([
      ['Shared disk 1', 'Spool, Data directory'],
      ['Shared disk 2', 'Backend a, Backend b'],
      ['Backend c', undefined],
    ]);
  });

  const point = (at: number, requests: number, hits = 0, misses = 0, server = 0): HistoryPoint => ({ at, seconds: 5, requests, client: 0, server, latencyMs: requests ? 4 : 0, hits, misses });

  const START = 'process_start_time_seconds 1000\n';

  test('live: the newest rate per second, the window figures and trend lines', () => {
    const l = liveFigures(parsePrometheus(METRICS_FIXTURE + START), [point(0, 10, 3, 1), point(5000, 50, 1, 0, 2), point(65_000, 25, 0, 0)], 1_100_000, 5);
    expect([l.state, l.window]).toEqual(['live', '1 min']);
    expect(l.tiles.map((t) => [t.title, t.value, t.detail])).toEqual([
      ['Requests', '5.0/s', '500 since the proxy started'],
      ['Average Latency', '4.0 ms', 'Of the requests in the last 1 min'],
      ['Server Errors', '2.4%', '2 of 85 requests in the last 1 min'],
      ['Cache Hit Rate', '80.0%', '4 hits of 5 lookups in the last 1 min'],
    ]);
    expect(l.tiles[0].spark?.values).toEqual([2, 10, 5]);
  });

  test('warming: the figures since the start, no trend line yet', () => {
    const l = liveFigures(parsePrometheus(METRICS_FIXTURE + START), [point(0, 10)], 1_100_000, 5);
    expect(l.state).toBe('warming');
    expect(l.note).toMatch(/^Collecting data/);
    expect(l.tiles.map((t) => [t.value, t.detail, t.spark])).toEqual([
      ['5.0/s', 'Average of 500 requests since the proxy started', null],
      ['12.5 ms', 'Of the requests since the proxy started', null],
      ['2.0%', '10 of 500 requests since the proxy started', null],
      ['75.0%', '75 hits of 100 lookups since the proxy started', null],
    ]);
  });

  test('a window with no requests falls back to the figures since the start', () => {
    const l = liveFigures(parsePrometheus(METRICS_FIXTURE + START), [point(0, 0), point(5000, 0)], 1_100_000, 5);
    expect(l.state).toBe('live');
    expect(l.tiles.slice(1).map((t) => t.detail)).toEqual(['Of the requests since the proxy started', '10 of 500 requests since the proxy started', '75 hits of 100 lookups since the proxy started']);
  });

  test('the note says how much history exists, never a window longer or shorter than the data', () => {
    const m = parsePrometheus(METRICS_FIXTURE + START);
    const short = liveFigures(m, [point(0, 10), point(1000, 10)], 1_100_000, 5).note;
    expect(short).toBe('1 s of data so far; the charts keep the last 5 min. A sample every 5 seconds while this tab is in view');
    const some = liveFigures(m, [point(0, 10), point(65_000, 10)], 1_100_000, 5).note;
    expect(some).toMatch(/^1 min of data so far; the charts keep the last 5 min/);
    const full = Array.from({ length: MAX_HISTORY }, (_, i) => point(i * 5000, 1));
    expect(liveFigures(m, full, 1_100_000, 5).note).toBe('The last 5 min, a sample every 5 seconds while this tab is in view');
    expect(liveFigures(m, [point(0, 10), point(5000, 10)], 1_100_000, null).note).toBe('5 s of data so far. Automatic refresh is off: each Refresh adds a sample');
    // The 30-second choice: the note names its cadence and the charts keep 30 minutes.
    expect(liveFigures(m, [point(0, 10), point(30_000, 10)], 1_100_000, 30).note).toBe('30 s of data so far; the charts keep the last 30 min. A sample every 30 seconds while this tab is in view');
    expect(liveFigures(m, Array.from({ length: MAX_HISTORY }, (_, i) => point(i * 30_000, 10)), 1_100_000, 30).note).toBe('The last 30 min, a sample every 30 seconds while this tab is in view');
  });

  test('a rate of zero is said in words and keeps the total since the start; a tiny rate is never 0.0/s', () => {
    const l = liveFigures(parsePrometheus(METRICS_FIXTURE + START), [point(0, 10), point(5000, 0)], 1_100_000, 5);
    expect(l.tiles[0]).toMatchObject({ title: 'Requests', value: 'None now', detail: '500 since the proxy started' });
    const slow = liveFigures(parsePrometheus(METRICS_FIXTURE + START), [point(0, 10)], 100_000_000, 5);
    expect(slow.tiles[0].value).toBe('<0.1/s');
    expect(rateText(0)).toBe('0.0/s');
    expect(rateText(0.03)).toBe('<0.1/s');
  });

  test('idle: no request since the start is one note and no tile', () => {
    const l = liveFigures(parsePrometheus(START), [], 6_400_000, 5);
    expect([l.state, l.tiles]).toEqual(['idle', []]);
    expect(l.note).toBe('No requests since the proxy started 1h 30m ago. The live figures start with the first request.');
  });

  test('a stacked series is the running sum; a ring share is clamped to 0–100', () => {
    expect(stackSeries([{ name: 'a', values: [1, 2] }, { name: 'b', values: [3, -1] }]).map((s) => s.values)).toEqual([[1, 2], [4, 2]]);
    expect([ringShare(0.624), ringShare(-1), ringShare(2), ringShare(NaN)]).toEqual([62.4, 0, 100, 0]);
  });
});
