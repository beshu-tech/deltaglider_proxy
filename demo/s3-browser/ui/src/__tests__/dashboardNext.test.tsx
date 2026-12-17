import { act, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { focusManager } from '@tanstack/react-query';
import { afterEach, beforeEach, describe, expect, test, vi } from 'vitest';
import { usageScan } from '../test/usage';
import { json, mockFetch } from '../test/fetchMock';
import { renderWithQuery } from '../test/render';
import { FIXTURE_TEXTS, METRICS_FIXTURE } from '../test/metrics';

vi.mock('../s3client', () => ({ listBuckets: async () => [] }));

import MetricsPage from '../components/MetricsPage';
import { DashboardView } from '../next/DashboardPage';

let http: ReturnType<typeof mockFetch>;
const scrapes = () => http.callsTo('GET', '/_/metrics');
const text = (body: string, status = 200) => new Response(body, { status, headers: { 'content-type': 'text/plain' } });
const BUCKETS = [
  { bucket: 'photos', object_count: 3, logical_bytes: 4096, stored_bytes: 1024, savings_percentage: 75, last_scan_at: null, never_scanned: false, scan: usageScan(), running: null },
];

beforeEach(() => {
  http = mockFetch();
  http.on('GET', '/_/api/admin/config', json({ env_overrides: [] }));
  http.on('GET', '/_/api/admin/usage', json({ buckets: BUCKETS }));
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
    expect([...statuses.querySelectorAll('.kit-meter')].map((r) => r.textContent)).toEqual(['2xx450', '4xx40', '5xx10']);
    const savings = await screen.findByRole('heading', { level: 2, name: 'Savings by Bucket' });
    expect(savings.closest('section')).toHaveTextContent('photos1.0 KiB stored of 4.0 KiB75.0%');
    expect(screen.getByRole('heading', { level: 2, name: 'Authentication' }).closest('section')).toHaveTextContent('bad_signature2');
    // No chart before two changes: one sentence says why.
    expect(screen.getByText('Waiting for data: the charts start after two more samples')).toBeInTheDocument();
  });

  test('the charts draw after three scrapes, each with a hidden table of its points', async () => {
    vi.useFakeTimers({ shouldAdvanceTime: true });
    let n = 0;
    http.on('GET', '/_/metrics', () => text(METRICS_FIXTURE.replace('status="200"} 300', `status="200"} ${300 + 10 * n++}`).replace('cache_hits_total 75', `cache_hits_total ${75 + n}`)));
    board();
    await screen.findByRole('heading', { level: 2, name: 'Recent Activity' });
    await act(() => vi.advanceTimersByTimeAsync(5_100));
    await waitFor(() => expect(scrapes()).toHaveLength(2));
    await act(() => vi.advanceTimersByTimeAsync(5_100));
    const table = await screen.findByRole('table', { name: 'Requests' });
    expect(within(table).getAllByRole('row')).toHaveLength(3);
    expect(within(table).getAllByRole('cell').map((c) => c.textContent)).toEqual(['10', '10']);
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
    expect(screen.getByRole('heading', { level: 2, name: 'Latency' }).closest('section')).toHaveTextContent('No requests since the proxy started');
    expect(screen.queryByRole('heading', { name: 'Authentication' })).toBeNull();
  });

  test('usage without the jobs database says so in the group', async () => {
    http.on('GET', '/_/metrics', text(METRICS_FIXTURE));
    http.on('GET', '/_/api/admin/usage', json({ disabled: true }));
    board();
    expect(await screen.findByText('Usage figures need the jobs database')).toBeInTheDocument();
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
