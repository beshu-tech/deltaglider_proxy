import { act, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { focusManager } from '@tanstack/react-query';
import { afterEach, beforeEach, describe, expect, test, vi } from 'vitest';
import { usageScan } from '../test/usage';
import { json, mockFetch } from '../test/fetchMock';
import { renderWithQuery } from '../test/render';
import { FIXTURE_TEXTS, METRICS_FIXTURE } from '../test/metrics';
import type { RunEntry } from '../adminApi';

const s3 = vi.hoisted(() => ({ buckets: [] as Array<{ name: string; unavailable?: string; backend?: { backendName: string } }> }));
vi.mock('../s3client', () => ({ listBuckets: async () => s3.buckets }));

import MetricsPage from '../components/MetricsPage';
import { DashboardView } from '../next/DashboardPage';
import { ToastProvider } from '../kit/Toast';

let http: ReturnType<typeof mockFetch>;
const scrapes = () => http.callsTo('GET', '/_/metrics');
const text = (body: string, status = 200) => new Response(body, { status, headers: { 'content-type': 'text/plain' } });
const BUCKETS = [
  { bucket: 'photos', object_count: 3, logical_bytes: 4096, stored_bytes: 1024, savings_percentage: 75, last_scan_at: 1, never_scanned: false, scan: usageScan({ object_count: 3, logical_bytes: 4096, stored_bytes: 1024 }), running: null },
];

const RUN: RunEntry = {
  id: 'maintenance:7', job_id: 'maintenance:7', origin: 'admin', kind: 'reencrypt', name: 'db-archive', scope: { bucket: 'db-archive' },
  trigger: 'oneoff', status: 'completed', progress: { processed: 40, bytes: 1024, failed: 0, skipped: 0 }, detail: {},
};
const DOWN = { status: 'unreachable', checked_at: 0, detail: 'connection refused' };
const UP = { status: 'healthy', checked_at: 0 };
const backendsWith = (local: object, offsite: object) =>
  json({ default_backend: 'local', backends: [
    { name: 'local', backend_type: 'filesystem', path: '/data', health: local, encryption: { mode: 'none', has_key: false, shim_active: false } },
    { name: 'offsite', backend_type: 's3', path: null, health: offsite, encryption: { mode: 'none', has_key: false, shim_active: false } },
  ] });

beforeEach(() => {
  localStorage.clear();
  http = mockFetch();
  s3.buckets = [{ name: 'photos' }];
  http.on('GET', '/_/api/admin/config', json({ env_overrides: [] }));
  http.on('GET', '/_/api/admin/usage', json({ buckets: BUCKETS }));
  http.on('GET', '/_/api/admin/backends', backendsWith(UP, DOWN));
  http.on('GET', '/_/api/admin/jobs/runs', json({ runs: [RUN] }));
});
afterEach(() => {
  vi.useRealTimers();
  focusManager.setFocused(undefined);
});

const board = () => renderWithQuery(<ToastProvider><DashboardView onSessionExpired={vi.fn()} /></ToastProvider>);

describe('Dashboard', () => {
  test('one /metrics scrape shows the same values as the classic dashboard', async () => {
    http.on('GET', '/_/metrics', text(METRICS_FIXTURE));
    const user = userEvent.setup();
    const classic = renderWithQuery(<MetricsPage />);
    await screen.findByText(/v9\.9\.9 · filesystem storage/);
    await user.click(screen.getByText('Detailed telemetry'));
    await screen.findByText('Avg encode');
    const classicText = document.body.textContent ?? '';
    classic.unmount();

    board();
    await screen.findByRole('heading', { level: 2, name: 'Requests' });
    const nextText = document.body.textContent ?? '';
    for (const t of FIXTURE_TEXTS) {
      expect(classicText, `classic shows ${t}`).toContain(t);
      expect(nextText, `new shows ${t}`).toContain(t);
    }
  });

  test('the figures: caption, tones in words, meters and the savings by bucket', async () => {
    http.on('GET', '/_/metrics', text(METRICS_FIXTURE));
    board();
    // The peak memory and the refresh choice sit at the top, not below the fold (UX r6 #11).
    expect(await screen.findByText('Version 9.9.9 · filesystem storage · peak memory 256.0 MiB')).toBeInTheDocument();
    expect(document.querySelector('.next-board')!.firstElementChild).toHaveTextContent('Refresh automatically');
    const requests = screen.getByRole('heading', { level: 2, name: 'Requests' }).closest('section')!;
    expect(within(requests).getByText('2.0%').closest('.kit-status')).toHaveAttribute('data-tone', 'warn');
    expect(requests).toHaveTextContent('10 of 500 requests');
    const statuses = screen.getByRole('heading', { level: 2, name: 'Responses by Status' }).closest('section')!;
    // The meters keep their order and values; the bars are to scale and say nothing a screen reader needs.
    expect([...statuses.querySelectorAll('.kit-meter')].map((r) => r.textContent)).toEqual(['2xx450', '4xx40', '5xx10']);
    const savings = await screen.findByRole('heading', { level: 2, name: 'Savings by Bucket' });
    expect(savings.closest('section')).toHaveTextContent('photos75.0% saved1.0 KiB stored of 4.0 KiB');
    const hero = screen.getByRole('heading', { level: 2, name: 'Storage Savings' }).closest('section')!;
    expect(hero).toHaveTextContent('75.0%saved');
    expect(hero).toHaveTextContent('Saved3.0 KiB');
    expect(hero).toHaveTextContent('3 objects in 1 bucket');
    expect(screen.getByRole('heading', { level: 2, name: 'Authentication' }).closest('section')).toHaveTextContent('bad_signature2');
    // No trend before two changes: one sentence says why, and the tiles show the figures since the start.
    expect(screen.getByText(/^Collecting data: the trend lines start in a few seconds/)).toBeInTheDocument();
    const tile = screen.getByRole('heading', { level: 3, name: 'Server Errors' }).closest('section')!;
    expect(tile).toHaveTextContent('2.0%10 of 500 requests since the proxy started');
  });

  test('buckets that hold objects but have no scan: Ready to measure, a Scan all buckets button and a "Not scanned" row per bucket (never "No buckets", "Empty" or 0 B)', async () => {
    http.on('GET', '/_/metrics', text(METRICS_FIXTURE));
    s3.buckets = [{ name: 'releases' }, { name: 'db-archive' }];
    // `releases` has a counter row that reads zero (older objects were deleted); `db-archive` has no row at all.
    http.on('GET', '/_/api/admin/usage', json({ buckets: [{ bucket: 'releases', object_count: 0, logical_bytes: 0, stored_bytes: 0, savings_percentage: null, last_scan_at: null, never_scanned: true, scan: null, running: null }] }));
    board();
    const hero = (await screen.findByRole('heading', { level: 2, name: 'Storage Savings' })).closest('section')!;
    expect(await within(hero).findByText('Ready to measure your savings')).toBeInTheDocument();
    expect(hero).toHaveTextContent("Scan your 2 buckets to see how much you really store.");
    expect(within(hero).getByRole('button', { name: 'Scan all buckets' })).toBeInTheDocument();
    expect(screen.queryByText('No buckets')).toBeNull();
    expect(screen.queryByText(/hold no objects yet/)).toBeNull();
    const bars = screen.getByRole('heading', { level: 2, name: 'Savings by Bucket' }).closest('section')!;
    expect(bars).toHaveTextContent('db-archiveNot scanned');
    expect(bars).toHaveTextContent('releasesNot scanned');
    expect(bars).not.toHaveTextContent('Empty');
    expect(bars).not.toHaveTextContent('0 B');
  });

  test('Scan all buckets scans the buckets one after another, says what runs, and Stop Scan ends it', async () => {
    http.on('GET', '/_/metrics', text(METRICS_FIXTURE));
    s3.buckets = [{ name: 'releases' }, { name: 'db-archive' }];
    http.on('GET', '/_/api/admin/usage', json({ buckets: [] }));
    http.on('POST', '/_/api/admin/jobs', json({ job_id: 5, id: 'maintenance:5' }));
    http.on('GET', /^\/_\/api\/admin\/usage\/releases/, json({ bucket: 'releases', prefix: '', scan: null, children: [], running: { job_id: 5, status: 'running', objects: 4, original_bytes: 40, stored_bytes: 10, pages_done: 1, started_at: '2026-12-01T00:00:00Z' }, last_run: { job_id: 5, status: 'running' } }));
    http.on('POST', '/_/api/admin/jobs/maintenance%3A5/cancel', json({ ok: true }));
    const user = userEvent.setup();
    board();
    await user.click(await screen.findByRole('button', { name: 'Scan all buckets' }));
    await waitFor(() => expect(http.callsTo('POST', '/_/api/admin/jobs')[0]?.body).toMatchObject({ kind: 'scan', params: { bucket: 'releases' } }));
    expect(await screen.findByText('Scanning releases. 1 more bucket waits')).toBeInTheDocument();
    await user.click(screen.getByRole('button', { name: 'Stop Scan' }));
    await waitFor(() => expect(screen.getByRole('button', { name: 'Scan all buckets' })).toBeInTheDocument());
    // Stop answers: the toast says the scan stopped.
    expect(await screen.findByText('Scan stopped')).toBeInTheDocument();
  });

  test('a Stop that comes after the scan ended (409) says the scan already finished, not a console error', async () => {
    http.on('GET', '/_/metrics', text(METRICS_FIXTURE));
    s3.buckets = [{ name: 'releases' }];
    http.on('GET', '/_/api/admin/usage', json({ buckets: [] }));
    http.on('POST', '/_/api/admin/jobs', json({ job_id: 5, id: 'maintenance:5' }));
    http.on('GET', /^\/_\/api\/admin\/usage\/releases/, json({ bucket: 'releases', prefix: '', scan: null, children: [], running: { job_id: 5, status: 'running', objects: 4, original_bytes: 40, stored_bytes: 10, pages_done: 1, started_at: '2026-12-01T00:00:00Z' }, last_run: { job_id: 5, status: 'running' } }));
    http.on('POST', '/_/api/admin/jobs/maintenance%3A5/cancel', json({ error: 'job is not active (already finished or unknown id)' }, 409));
    const user = userEvent.setup();
    board();
    await user.click(await screen.findByRole('button', { name: 'Scan the bucket' }));
    await screen.findByText(/^Scanning releases/);
    await user.click(screen.getByRole('button', { name: 'Stop Scan' }));
    expect(await screen.findByText('The scan already finished')).toBeInTheDocument();
  });

  test('every bucket scanned: the caption starts with a full sentence', async () => {
    http.on('GET', '/_/metrics', text(METRICS_FIXTURE));
    board();
    const hero = (await screen.findByRole('heading', { level: 2, name: 'Storage Savings' })).closest('section')!;
    await within(hero).findByText('75.0%');
    expect(hero).toHaveTextContent('Each bucket size is its running counter, which every write updates and a scan checks against the backend.');
    expect(hero).not.toHaveTextContent('The running counter of each bucket');
  });

  test('Updated <age> shows; a failed refresh keeps the figures and says it failed with the age of the figures (both interfaces)', async () => {
    let up = true;
    http.on('GET', '/_/metrics', () => (up ? text(METRICS_FIXTURE) : text('', 503)));
    http.on('GET', '/_/api/admin/backends', backendsWith(UP, UP));
    const user = userEvent.setup();
    board();
    expect(await screen.findByText(/^Updated /)).toBeInTheDocument();
    up = false;
    await user.click(screen.getByRole('button', { name: 'Refresh' }));
    const alert = await screen.findByRole('alert');
    expect(alert).toHaveTextContent(/^The last refresh failed\. [^.]+\. These figures are from (.+ ago|just now)$/);
    // The old figures stay on screen.
    expect(screen.getByRole('heading', { level: 2, name: 'Requests' })).toBeInTheDocument();
    up = true;
    await user.click(screen.getByRole('button', { name: 'Refresh' }));
    await waitFor(() => expect(screen.queryByRole('alert')).toBeNull());
    expect(screen.getByText(/^Updated /)).toBeInTheDocument();
  });

  test('a backend that does not answer is said at the top and in the savings card; "Updated" and "No buckets" never stand for it (UX r7 #3)', async () => {
    http.on('GET', '/_/metrics', text(METRICS_FIXTURE));
    http.on('GET', '/_/api/admin/backends', backendsWith(DOWN, UP));
    s3.buckets = [];
    http.on('GET', '/_/api/admin/usage', json({ buckets: [] }));
    board();
    const alert = await screen.findByRole('alert');
    expect(alert).toHaveTextContent(/^The backend “local” does not answer\. Its buckets are not in the storage figures\. The other figures were updated (.+ ago|just now)$/);
    const hero = screen.getByRole('heading', { level: 2, name: 'Storage Savings' }).closest('section')!;
    await within(hero).findByText('The buckets cannot be listed. The backend “local” does not answer.');
    expect(screen.queryByText('No buckets')).toBeNull();
    expect(screen.queryByText(/^Updated /)).toBeNull();
  });

  test('the server has not closed the backend yet, but its bucket list flags the bucket: the Dashboard says so, never "No buckets" (UX r8 #3)', async () => {
    http.on('GET', '/_/metrics', text(METRICS_FIXTURE));
    http.on('GET', '/_/api/admin/backends', backendsWith(UP, UP));
    s3.buckets = [{ name: 'photos', unavailable: 'endpoint unreachable (no connection) — The proxy cannot reach the backend. Check the endpoint URL, the network and the DNS settings.', backend: { backendName: 'offsite' } }];
    http.on('GET', '/_/api/admin/usage', json({ buckets: [] }));
    board();
    const hero = (await screen.findByRole('heading', { level: 2, name: 'Storage Savings' })).closest('section')!;
    await within(hero).findByText('The buckets cannot be listed. The backend “offsite” does not answer.');
    expect(screen.queryByText('No buckets')).toBeNull();
    expect(await screen.findByRole('alert')).toHaveTextContent(/^The backend “offsite” does not answer\./);
  });

  test('the classic dashboard says the same when a backend does not answer', async () => {
    http.on('GET', '/_/metrics', text(METRICS_FIXTURE));
    http.on('GET', '/_/api/admin/backends', backendsWith(DOWN, UP));
    renderWithQuery(<MetricsPage />);
    expect(await screen.findByRole('alert')).toHaveTextContent(/^The backend “local” does not answer\. Its buckets are not in the storage figures\./);
    expect(screen.queryByText(/^Updated /)).toBeNull();
  });

  test('the classic dashboard says the same when a refresh fails', async () => {
    let up = true;
    http.on('GET', '/_/metrics', () => (up ? text(METRICS_FIXTURE) : text('', 503)));
    http.on('GET', '/_/api/admin/backends', backendsWith(UP, UP));
    const user = userEvent.setup();
    renderWithQuery(<MetricsPage />);
    expect(await screen.findByText(/^Updated /)).toBeInTheDocument();
    up = false;
    await user.click(screen.getByRole('button', { name: 'Refresh now' }));
    expect(await screen.findByRole('alert')).toHaveTextContent(/^The last refresh failed\. /);
  });

  test('some buckets scanned: the figures count, the caption says the rest is an estimate, and the button scans the rest', async () => {
    http.on('GET', '/_/metrics', text(METRICS_FIXTURE));
    s3.buckets = [{ name: 'photos' }, { name: 'raw' }];
    board();
    const hero = (await screen.findByRole('heading', { level: 2, name: 'Storage Savings' })).closest('section')!;
    expect(await within(hero).findByRole('button', { name: 'Scan 1 more bucket' })).toBeInTheDocument();
    expect(hero).toHaveTextContent('1 of 2 buckets is not scanned');
    expect(hero).toHaveTextContent('75.0%saved');
    const bars = screen.getByRole('heading', { level: 2, name: 'Savings by Bucket' }).closest('section')!;
    expect(bars).toHaveTextContent('photos75.0% saved');
    expect(bars).toHaveTextContent('rawNot scanned');
  });

  test('a stale scan never overrides the counter: the hero, the bar and the bucket page read one figure (UX r5 #1)', async () => {
    http.on('GET', '/_/metrics', text(METRICS_FIXTURE));
    // The scan found one 2.9 KiB object; 305 writes since then moved the counter on.
    http.on('GET', '/_/api/admin/usage', json({ buckets: [{ bucket: 'photos', object_count: 305, logical_bytes: 1_000_000, stored_bytes: 340_000, savings_percentage: 66, last_scan_at: 1, never_scanned: false, scan: usageScan({ object_count: 1, logical_bytes: 2958, stored_bytes: 3072, scanned_at: new Date(Date.now() - 22 * 60_000).toISOString() }), running: null }] }));
    board();
    const hero = (await screen.findByRole('heading', { level: 2, name: 'Storage Savings' })).closest('section')!;
    expect(await within(hero).findByText('66.0%')).toBeInTheDocument();
    expect(hero).toHaveTextContent('305 objects in 1 bucket');
    expect(hero).toHaveTextContent('Newest scan 22m ago');
    const bars = screen.getByRole('heading', { level: 2, name: 'Savings by Bucket' }).closest('section')!;
    expect(bars).toHaveTextContent('photos66.0% saved332.0 KiB stored of 976.6 KiB · scanned 22m ago');
    expect(bars).not.toHaveTextContent('None saved');
  });

  test('a monthly figure under a cent keeps its words and unit small and on one line (UX r8 #5)', async () => {
    http.on('GET', '/_/metrics', text(METRICS_FIXTURE));
    http.on('GET', '/_/api/admin/usage', json({ buckets: [{ bucket: 'photos', object_count: 3, logical_bytes: 5_000, stored_bytes: 3_000, savings_percentage: 40, last_scan_at: 1, never_scanned: false, scan: usageScan({ logical_bytes: 5_000, stored_bytes: 3_000 }), running: null }] }));
    board();
    const hero = (await screen.findByRole('heading', { level: 2, name: 'Storage Savings' })).closest('section')!;
    const figure = (await within(hero).findByText('Est. Monthly Savings')).closest('.next-figure')!;
    const value = figure.querySelector('dd')!;
    expect(value).toHaveTextContent('under $0.01/mo');
    expect([...value.querySelectorAll('.next-figure__unit')].map((e) => e.textContent)).toEqual(['under ', '/mo']);
    expect(value).toHaveClass('next-figure__nowrap');
  });

  test('the cost, the bucket that saves the most and the buckets with compression off come back (UX r5 #11)', async () => {
    http.on('GET', '/_/metrics', text(METRICS_FIXTURE));
    s3.buckets = [{ name: 'photos' }, { name: 'raw' }];
    const gib = 1024 ** 3;
    http.on('GET', '/_/api/admin/config', json({ env_overrides: [], bucket_policies: { raw: { compression: false } } }));
    http.on('GET', '/_/api/admin/usage', json({ buckets: [
      { bucket: 'photos', object_count: 3, logical_bytes: 100 * gib, stored_bytes: 25 * gib, savings_percentage: 75, last_scan_at: 1, never_scanned: false, scan: usageScan({ logical_bytes: 100 * gib, stored_bytes: 25 * gib }), running: null },
      { bucket: 'raw', object_count: 2, logical_bytes: 20 * gib, stored_bytes: 20 * gib, savings_percentage: 0, last_scan_at: 1, never_scanned: false, scan: usageScan({ logical_bytes: 20 * gib, stored_bytes: 20 * gib }), running: null },
    ] }));
    const user = userEvent.setup();
    board();
    const hero = (await screen.findByRole('heading', { level: 2, name: 'Storage Savings' })).closest('section')!;
    expect(await within(hero).findByText('Est. Monthly Savings')).toBeInTheDocument();
    // 75 GiB saved at the default Hetzner price.
    expect(hero).toHaveTextContent('Est. Monthly Savings$0.39/mo');
    expect(hero).toHaveTextContent('photos saves the most: 75.0 GiB');
    expect(hero).toHaveTextContent('at $0.00524/GiB');
    const left = screen.getByRole('heading', { level: 2, name: 'Left on the Table' }).closest('section')!;
    expect(left).toHaveTextContent('1 bucket with compression off');
    expect(left).toHaveTextContent('raw20.0 GiB · est. +$0.07/mo');
    // The price is a choice, kept for both dashboards.
    await user.selectOptions(screen.getByRole('combobox', { name: 'Price per GiB and month' }), 'AWS S3: $0.023');
    expect(hero).toHaveTextContent('Est. Monthly Savings$1.72/mo');
    expect(hero).toHaveTextContent('at $0.023/GiB');
    expect(localStorage.getItem('dg-cost-per-gb')).toBe('0.023');
  });

  test('Refresh Automatically offers 5 seconds, 30 seconds and Off; 30 seconds scrapes every 30 seconds (UX r5 #11)', async () => {
    vi.useFakeTimers({ shouldAdvanceTime: true });
    http.on('GET', '/_/metrics', text(METRICS_FIXTURE));
    const user = userEvent.setup({ advanceTimers: vi.advanceTimersByTime });
    board();
    await screen.findByRole('heading', { level: 2, name: 'Requests' });
    const choice = screen.getByRole('combobox', { name: 'Refresh automatically' });
    expect([...choice.querySelectorAll('option')].map((o) => o.textContent)).toEqual(['Every 5 seconds', 'Every 30 seconds', 'Off']);
    await user.selectOptions(choice, 'Every 30 seconds');
    // Past the warm-up, the scrape follows the choice.
    await act(() => vi.advanceTimersByTimeAsync(5_000));
    const seen = scrapes().length;
    await act(() => vi.advanceTimersByTimeAsync(20_000));
    expect(scrapes()).toHaveLength(seen);
    await act(() => vi.advanceTimersByTimeAsync(11_000));
    expect(scrapes().length).toBeGreaterThan(seen);
    expect(screen.getByText('Every 30 seconds, while this tab is in view')).toBeInTheDocument();
  });

  test('the charts draw after three scrapes a second apart, each with a hidden table of its rates', async () => {
    vi.useFakeTimers({ shouldAdvanceTime: true });
    let n = 0;
    http.on('GET', '/_/metrics', () => text(METRICS_FIXTURE.replace('status="200"} 300', `status="200"} ${300 + 10 * n++}`).replace('cache_hits_total 75', `cache_hits_total ${75 + n}`)));
    board();
    await screen.findByRole('heading', { level: 2, name: 'Recent Activity' });
    // The warm-up cadence: a scrape a second until two samples exist.
    await act(() => vi.advanceTimersByTimeAsync(1_100));
    await waitFor(() => expect(scrapes()).toHaveLength(2));
    await act(() => vi.advanceTimersByTimeAsync(1_100));
    const table = await screen.findByRole('table', { name: 'Requests' });
    expect(within(table).getAllByRole('row')).toHaveLength(3);
    expect(within(table).getAllByRole('columnheader').map((c) => c.textContent)).toEqual(['Time', 'Success', 'Client errors', 'Server errors']);
    // The table holds each series' own rate, not the stacked sums the drawing uses: 10 requests in about a second.
    const cells = within(table).getAllByRole('cell').map((c) => c.textContent);
    expect(cells.filter((_, i) => i % 3 !== 0)).toEqual(['0.0/s', '0.0/s', '0.0/s', '0.0/s']);
    for (const c of cells.filter((_, i) => i % 3 === 0)) expect(Number(c?.replace('/s', ''))).toBeGreaterThan(5);
    // The tiles: the rate per second of the newest sample, and a line with a text for a screen reader.
    const tile = screen.getByRole('heading', { level: 3, name: 'Requests' }).closest('section')!;
    expect(tile.querySelector('.kit-tile__value')?.textContent).toMatch(/^\d+(\.\d)?\/s$/);
    expect(tile).toHaveTextContent(/Requests per second from \d/);
    // Then the usual cadence.
    const seen = scrapes().length;
    await act(() => vi.advanceTimersByTimeAsync(2_000));
    expect(scrapes()).toHaveLength(seen);
    const lookups = screen.getByRole('table', { name: 'Cache Lookups' });
    expect(within(lookups).getAllByRole('columnheader').map((c) => c.textContent)).toEqual(['Time', 'Hits', 'Misses']);
    expect(screen.getByRole('table', { name: 'Average Latency' })).toBeInTheDocument();
  });

  test('polling stops in a hidden tab and when Refresh Automatically is off; Refresh loads once', async () => {
    vi.useFakeTimers({ shouldAdvanceTime: true });
    http.on('GET', '/_/metrics', text(METRICS_FIXTURE));
    const user = userEvent.setup({ advanceTimers: vi.advanceTimersByTime });
    board();
    await screen.findByRole('heading', { level: 2, name: 'Requests' });
    expect(scrapes()).toHaveLength(1);
    act(() => focusManager.setFocused(false));
    await act(() => vi.advanceTimersByTimeAsync(20_000));
    expect(scrapes()).toHaveLength(1);
    act(() => focusManager.setFocused(true));
    await waitFor(() => expect(scrapes().length).toBeGreaterThan(1));
    const seen = scrapes().length;
    await user.selectOptions(screen.getByRole('combobox', { name: 'Refresh automatically' }), 'Off');
    await act(() => vi.advanceTimersByTimeAsync(20_000));
    expect(scrapes()).toHaveLength(seen);
    await user.click(screen.getByRole('button', { name: 'Refresh' }));
    await waitFor(() => expect(scrapes()).toHaveLength(seen + 1));
  });

  test('a failed scrape is one state with Retry; an empty scrape shows no value', async () => {
    http.on('GET', '/_/metrics', text('', 500));
    const user = userEvent.setup();
    board();
    expect(await screen.findByRole('heading', { name: 'Metrics Cannot Be Loaded' })).toBeInTheDocument();
    expect(screen.queryByRole('heading', { level: 2, name: 'Requests' })).toBeNull();
    http.on('GET', '/_/metrics', text(''));
    await user.click(screen.getByRole('button', { name: 'Retry' }));
    const requests = (await screen.findByRole('heading', { level: 2, name: 'Requests' })).closest('section')!;
    expect(requests).toHaveTextContent('Average Latency—');
    // No request since the start: one note instead of empty tiles and charts.
    expect(screen.getByRole('heading', { level: 2, name: 'Recent Activity' }).closest('section')).toHaveTextContent('No requests since the proxy started. The live figures start with the first request.');
    expect(screen.queryByRole('heading', { level: 3, name: 'Requests' })).toBeNull();
    expect(screen.queryByRole('heading', { level: 2, name: 'Latency' })).toBeNull();
    expect(screen.queryByRole('heading', { name: 'Authentication' })).toBeNull();
    expect(screen.getByRole('heading', { level: 2, name: 'Disks' }).closest('section')).toHaveTextContent('Not measured yet');
  });

  test('a failed first scrape stops the polling: Retry stays the same button until it is pressed', async () => {
    vi.useFakeTimers({ shouldAdvanceTime: true });
    http.on('GET', '/_/metrics', text('', 500));
    board();
    const retry = await screen.findByRole('button', { name: 'Retry' });
    await act(() => vi.advanceTimersByTimeAsync(6_000));
    expect(scrapes()).toHaveLength(1);
    expect(screen.getByRole('button', { name: 'Retry' })).toBe(retry);
  });

  test('a first scrape that fails after the warm-up tick stops the polling too: a later 200 never replaces Retry', async () => {
    vi.useFakeTimers({ shouldAdvanceTime: true });
    http.on('GET', '/_/metrics', () => new Promise<Response>((r) => setTimeout(() => r(text('boom', 500)), 2_500)));
    board();
    await act(() => vi.advanceTimersByTimeAsync(2_600));
    const retry = await screen.findByRole('button', { name: 'Retry' });
    http.on('GET', '/_/metrics', text(METRICS_FIXTURE));
    await act(() => vi.advanceTimersByTimeAsync(6_000));
    expect(scrapes()).toHaveLength(1);
    expect(screen.getByRole('button', { name: 'Retry' })).toBe(retry);
  });

  test('backends as chips with the state in words, each a link to its page; the newest jobs as links', async () => {
    http.on('GET', '/_/metrics', text(METRICS_FIXTURE));
    board();
    const backends = (await screen.findByRole('heading', { level: 2, name: 'Backends' })).closest('section')!;
    const local = await within(backends).findByRole('link', { name: /local/ });
    expect(local).toHaveTextContent('localReachable');
    expect(local.getAttribute('href')).toContain('backends/local');
    expect(within(backends).getByRole('link', { name: /offsite/ }).querySelector('.kit-status')).toHaveAttribute('data-tone', 'bad');
    const jobs = screen.getByRole('heading', { level: 2, name: 'Recent Jobs' }).closest('section')!;
    const run = await within(jobs).findByRole('link', { name: /db-archive/ });
    expect(run.getAttribute('href')).toContain('job=maintenance%3A7');
    expect(within(jobs).getByRole('link', { name: 'Show All Jobs' })).toBeInTheDocument();
  });

  test('disk gauges from the monitor: the level in words and the tone on the bar', async () => {
    http.on('GET', '/_/metrics', text(`${METRICS_FIXTURE}deltaglider_disk_total_bytes{path_role="data"} 1000\ndeltaglider_disk_free_bytes{path_role="data"} 50\ndeltaglider_disk_level{path_role="data"} 3\n`));
    board();
    const disks = (await screen.findByRole('heading', { level: 2, name: 'Disks' })).closest('section')!;
    expect(disks).toHaveTextContent('Data directory950 B of 1000 B95.0% · Critical');
    expect(disks.querySelector('.kit-meter__fill')).toHaveAttribute('data-tone', 'bad');
  });

  test('roles on one disk: a short name, the count, and the roles in a tooltip and for a screen reader', async () => {
    const shared = ['spool_dir_total_bytes 1000', 'spool_dir_free_bytes 100', 'disk_total_bytes{path_role="data"} 1000', 'disk_free_bytes{path_role="data"} 100'].map((l) => `deltaglider_${l}\n`).join('');
    http.on('GET', '/_/metrics', text(METRICS_FIXTURE + shared));
    board();
    const disks = (await screen.findByRole('heading', { level: 2, name: 'Disks' })).closest('section')!;
    const label = await within(disks).findByTitle('Spool, Data directory');
    expect(label).toHaveTextContent('Shared disk (Spool, Data directory)');
    expect(label.querySelector('.kit-sr-only')).toHaveTextContent('(Spool, Data directory)');
    expect(disks).toHaveTextContent('2 roles · 900 B of 1000 B90.0%');
  });

  test('no savings: a quiet ring with the reason, never a grey 0.0%', async () => {
    http.on('GET', '/_/metrics', text(METRICS_FIXTURE));
    http.on('GET', '/_/api/admin/usage', json({ buckets: [{ ...BUCKETS[0], logical_bytes: 1000, stored_bytes: 1000, scan: usageScan({ object_count: 3, logical_bytes: 1000, stored_bytes: 1000 }) }] }));
    board();
    const hero = (await screen.findByRole('heading', { level: 2, name: 'Storage Savings' })).closest('section')!;
    await within(hero).findByText('Nothing saved yet');
    expect(hero.querySelector('.kit-ring')).toHaveAttribute('data-quiet');
    expect(hero).toHaveTextContent(/Nothing saved yet: savings start when a bucket stores similar versions/);
    expect(hero).not.toHaveTextContent('0.0%');
  });

  test('usage without the jobs database says so in the group', async () => {
    http.on('GET', '/_/metrics', text(METRICS_FIXTURE));
    http.on('GET', '/_/api/admin/usage', json({ disabled: true }));
    board();
    expect(await screen.findByText('Usage figures need the jobs database')).toBeInTheDocument();
    // The hero says it once; the bars by bucket are left out.
    expect(screen.queryByRole('heading', { name: 'Savings by Bucket' })).toBeNull();
  });

  test('a failed usage read says what to do in the group; the metrics stay', async () => {
    http.on('GET', '/_/metrics', text(METRICS_FIXTURE));
    http.on('GET', '/_/api/admin/usage', json({ error: 'boom' }, 500));
    board();
    const group = (await screen.findByRole('heading', { level: 2, name: 'Storage Savings' })).closest('section')!;
    await waitFor(() => expect(group.textContent).toMatch(/\S/));
    expect(group.textContent).not.toMatch(/500/);
    expect(screen.getByRole('heading', { level: 2, name: 'Requests' })).toBeInTheDocument();
    // R19-15: the header does not claim "Updated" for the panel that failed.
    await waitFor(() => expect(screen.getByRole('alert')).toHaveTextContent(/^Storage Savings did not load\..*The other figures were updated/));
    expect(screen.queryByText(/^Updated /)).toBeNull();
  });
});
