import { act, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { focusManager } from '@tanstack/react-query';
import { afterEach, beforeEach, describe, expect, test, vi } from 'vitest';
import { usageScan } from '../test/usage';
import { json, mockFetch } from '../test/fetchMock';
import { renderWithQuery } from '../test/render';
import { FIXTURE_TEXTS, METRICS_FIXTURE } from '../test/metrics';
import type { RunEntry } from '../adminApi';

vi.mock('../s3client', () => ({ listBuckets: async () => [] }));

import MetricsPage from '../components/MetricsPage';
import { DashboardView } from '../next/DashboardPage';

let http: ReturnType<typeof mockFetch>;
const scrapes = () => http.callsTo('GET', '/_/metrics');
const text = (body: string, status = 200) => new Response(body, { status, headers: { 'content-type': 'text/plain' } });
const BUCKETS = [
  { bucket: 'photos', object_count: 3, logical_bytes: 4096, stored_bytes: 1024, savings_percentage: 75, last_scan_at: null, never_scanned: false, scan: usageScan(), running: null },
];

const RUN: RunEntry = {
  id: 'maintenance:7', job_id: 'maintenance:7', origin: 'admin', kind: 'reencrypt', name: 'db-archive', scope: { bucket: 'db-archive' },
  trigger: 'oneoff', status: 'completed', progress: { processed: 40, bytes: 1024, failed: 0, skipped: 0 }, detail: {},
};
const DOWN = { status: 'unreachable', checked_at: 0, detail: 'connection refused' };

beforeEach(() => {
  http = mockFetch();
  http.on('GET', '/_/api/admin/config', json({ env_overrides: [] }));
  http.on('GET', '/_/api/admin/usage', json({ buckets: BUCKETS }));
  http.on('GET', '/_/api/admin/backends', json({ default_backend: 'local', backends: [
    { name: 'local', backend_type: 'filesystem', path: '/data', health: { status: 'healthy', checked_at: 0 }, encryption: { mode: 'none', has_key: false, shim_active: false } },
    { name: 'offsite', backend_type: 's3', path: null, health: DOWN, encryption: { mode: 'none', has_key: false, shim_active: false } },
  ] }));
  http.on('GET', '/_/api/admin/jobs/runs', json({ runs: [RUN] }));
});
afterEach(() => {
  vi.useRealTimers();
  focusManager.setFocused(undefined);
});

const board = () => renderWithQuery(<DashboardView onSessionExpired={vi.fn()} />);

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
    expect(await screen.findByText('Version 9.9.9 · filesystem storage')).toBeInTheDocument();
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
    await user.click(screen.getByRole('switch', { name: 'Refresh Automatically' }));
    await act(() => vi.advanceTimersByTimeAsync(20_000));
    expect(scrapes()).toHaveLength(seen);
    await user.click(screen.getByRole('button', { name: 'Refresh' }));
    await waitFor(() => expect(scrapes()).toHaveLength(seen + 1));
  });

  test('a failed scrape is one state with Retry; an empty scrape shows no value', async () => {
    http.on('GET', '/_/metrics', text('', 500));
    const user = userEvent.setup();
    board();
    expect(await screen.findByRole('heading', { name: 'The Metrics Cannot Be Loaded' })).toBeInTheDocument();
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
    http.on('GET', '/_/api/admin/usage', json({ buckets: [{ ...BUCKETS[0], logical_bytes: 1000, stored_bytes: 1000 }] }));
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
  });
});
