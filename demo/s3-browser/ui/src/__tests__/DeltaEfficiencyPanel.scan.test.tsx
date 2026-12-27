/**
 * The compression-health scan as a query: a 202 polls every 3 s until the
 * report lands, the report belongs to its (bucket, min deltas), and a
 * re-scan starts a new scan job and polls it from scratch; no report starts one.
 */
import { act, screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import DeltaEfficiencyPanel from '../components/DeltaEfficiencyPanel';
import { json, mockFetch } from '../test/fetchMock';
import { renderWithQuery } from '../test/render';

const GET = /^\/_\/api\/admin\/diagnostics\/delta-efficiency\?/;
const POST = '/_/api/admin/jobs';
const START = { kind: 'scan', params: { bucket: 'db-archive', what: 'delta_efficiency' } };
const RUNNING = { bucket: 'releases', min_deltas: 3, scanning: true, status: 'scan_running', listed_keys: 0 };
const report = (bucket: string, prefix: string, efficiency: string) => ({
  bucket, prefix, deltas: 5, passthrough: 0, reference_bytes: 1000, total_delta_bytes: 4000,
  total_original_bytes: 5000, median_delta_bytes: 800, max_delta_bytes: 900, savings_bytes: 1000,
  efficiency, ratio_median: 0.8, original_size_estimated: false, explanation: 'reference is stale',
});
const result = (bucket: string, reports: unknown[]) => ({
  bucket, scanned_deltaspaces: 4, reported_deltaspaces: reports.length, min_deltas: 3, reports,
  computed_at: '2026-10-30T10:00:00Z', cached: false,
});

let http: ReturnType<typeof mockFetch>;
const gets = () => http.calls.filter((c) => c.method === 'GET' && GET.test(c.path));
beforeEach(() => {
  http = mockFetch();
  http.on('GET', '/_/api/admin/buckets', json({ buckets: [{ name: 'releases' }, { name: 'db-archive' }] }));
});
afterEach(() => {
  vi.useRealTimers();
  vi.unstubAllGlobals();
});

async function clickScan(user: ReturnType<typeof userEvent.setup>) {
  const scan = await screen.findByRole('button', { name: /Scan/ });
  await waitFor(() => expect(scan).toBeEnabled());
  await user.click(scan);
}

test('nothing is fetched until Scan is clicked', async () => {
  renderWithQuery(<DeltaEfficiencyPanel />);
  await screen.findByRole('button', { name: /Scan/ });
  await new Promise((r) => setTimeout(r, 20));
  expect(gets()).toHaveLength(0);
});

test('a 202 polls every 3 s until the report lands', async () => {
  vi.useFakeTimers({ shouldAdvanceTime: true });
  let polls = 0;
  http.on('GET', GET, () => (++polls < 3
    ? json(RUNNING, 202)
    : json(result('db-archive', [report('db-archive', 'nightly/', 'poor')]))));
  const user = userEvent.setup({ advanceTimers: vi.advanceTimersByTime });
  renderWithQuery(<DeltaEfficiencyPanel />);
  await clickScan(user);
  expect(await screen.findByText('Scan running on the server…')).toBeInTheDocument();
  expect(gets()[0].path).toContain('bucket=db-archive');
  await act(() => vi.advanceTimersByTimeAsync(3100));
  await waitFor(() => expect(gets()).toHaveLength(2));
  await act(() => vi.advanceTimersByTimeAsync(3100));
  expect(await screen.findByText('1 of 1 folder needs a new reference')).toBeInTheDocument();
  expect(screen.queryByText('Scan running on the server…')).toBeNull();
  // The report ends the polling.
  await act(() => vi.advanceTimersByTimeAsync(10_000));
  expect(gets()).toHaveLength(3);
});

test('a scan that keeps listing runs past 300 s and shows its progress', async () => {
  // Prod: a 93 000-object bucket on a slow backend outlived the old fixed
  // 300 s ceiling while the server was still listing.
  vi.useFakeTimers({ shouldAdvanceTime: true });
  let polls = 0;
  http.on('GET', GET, () => {
    polls += 1;
    return polls <= 120
      ? json({ ...RUNNING, listed_keys: polls * 1000 }, 202)
      : json(result('db-archive', [report('db-archive', 'nightly/', 'poor')]));
  });
  const user = userEvent.setup({ advanceTimers: vi.advanceTimersByTime });
  renderWithQuery(<DeltaEfficiencyPanel />);
  await clickScan(user);
  await act(() => vi.advanceTimersByTimeAsync(3100));
  expect(await screen.findByText('Scanning: 2,000 objects listed…')).toBeInTheDocument();
  // One poll per step: the scan runs 6 minutes.
  for (let i = 0; i < 120; i++) await act(() => vi.advanceTimersByTimeAsync(3100));
  expect(await screen.findByText('1 of 1 folder needs a new reference')).toBeInTheDocument();
});

test('a scan that lists nothing new for 120 s fails', async () => {
  vi.useFakeTimers({ shouldAdvanceTime: true });
  http.on('GET', GET, json({ ...RUNNING, listed_keys: 5000 }, 202));
  const user = userEvent.setup({ advanceTimers: vi.advanceTimersByTime });
  renderWithQuery(<DeltaEfficiencyPanel />);
  await clickScan(user);
  expect(await screen.findByText('Scanning: 5,000 objects listed…')).toBeInTheDocument();
  await act(() => vi.advanceTimersByTimeAsync(125_000));
  expect(await screen.findByText(/listed no new object for 120 s/)).toBeInTheDocument();
});

test('an empty report says no scope met the threshold', async () => {
  http.on('GET', GET, json(result('db-archive', [])));
  const user = userEvent.setup();
  renderWithQuery(<DeltaEfficiencyPanel />);
  await clickScan(user);
  expect(await screen.findByText('No folder to report')).toBeInTheDocument();
});

test('a changed bucket drops the report', async () => {
  http.on('GET', GET, json(result('db-archive', [])));
  const user = userEvent.setup();
  renderWithQuery(<DeltaEfficiencyPanel />);
  await clickScan(user);
  await screen.findByText('No folder to report');
  await user.click(screen.getByRole('combobox', { name: 'Bucket' }));
  await user.click(await screen.findByTitle('releases'));
  await waitFor(() => expect(screen.queryByText('No folder to report')).toBeNull());
  expect(gets()).toHaveLength(1);
});

test('Re-scan POSTs a new scan, then reads its result', async () => {
  let rescanned = false;
  http.on('GET', GET, () => json(result('db-archive', rescanned ? [report('db-archive', 'nightly/', 'poor')] : [])));
  http.on('POST', POST, () => {
    rescanned = true;
    return json({ job_id: 4, id: 'maintenance:4' }, 202);
  });
  const user = userEvent.setup();
  renderWithQuery(<DeltaEfficiencyPanel />);
  await clickScan(user);
  await screen.findByText('No folder to report');
  await user.click(screen.getByRole('button', { name: /Re-scan/ }));
  await waitFor(() => expect(http.callsTo('POST', POST)).toHaveLength(1));
  expect(http.callsTo('POST', POST)[0].body).toEqual(START);
  expect(await screen.findByText('1 of 1 folder needs a new reference')).toBeInTheDocument();
  expect(gets()).toHaveLength(2);
});

test('no report younger than 1 hour starts a scan job and polls it', async () => {
  let started = false;
  http.on('GET', GET, () =>
    started
      ? json(result('db-archive', [report('db-archive', 'nightly/', 'poor')]))
      : json({ bucket: 'db-archive', min_deltas: 3, scanning: false, status: 'idle' }, 202),
  );
  http.on('POST', POST, () => {
    started = true;
    return json({ job_id: 4, id: 'maintenance:4' }, 202);
  });
  const user = userEvent.setup();
  renderWithQuery(<DeltaEfficiencyPanel />);
  await clickScan(user);
  await waitFor(() => expect(http.callsTo('POST', POST)).toHaveLength(1));
  expect(http.callsTo('POST', POST)[0].body).toEqual(START);
  expect(await screen.findByText('1 of 1 folder needs a new reference')).toBeInTheDocument();
});

test('an expired session sends the user to sign in', async () => {
  http.on('GET', GET, json({ error: 'unauthorized' }, 401));
  const onSessionExpired = vi.fn();
  const user = userEvent.setup();
  renderWithQuery(<DeltaEfficiencyPanel onSessionExpired={onSessionExpired} />);
  await clickScan(user);
  await waitFor(() => expect(onSessionExpired).toHaveBeenCalled());
});

// R38-6: the server answers cached:true for the report of the scan that the operator just ran; only a first answer from the cache is "cached".
test('a scan that the operator started shows no "cached" chip when its report lands', async () => {
  vi.useFakeTimers({ shouldAdvanceTime: true });
  let polls = 0;
  http.on('GET', GET, () => (++polls < 2
    ? json(RUNNING, 202)
    : json({ ...result('db-archive', [report('db-archive', 'nightly/', 'poor')]), cached: true })));
  const user = userEvent.setup({ advanceTimers: vi.advanceTimersByTime });
  renderWithQuery(<DeltaEfficiencyPanel />);
  await clickScan(user);
  await act(() => vi.advanceTimersByTimeAsync(3100));
  expect(await screen.findByText('1 of 1 folder needs a new reference')).toBeInTheDocument();
  expect(screen.queryByText('cached')).toBeNull();
});

test('a report that the first answer took from the server cache shows the "cached" chip', async () => {
  http.on('GET', GET, json({ ...result('db-archive', [report('db-archive', 'nightly/', 'poor')]), cached: true }));
  const user = userEvent.setup();
  renderWithQuery(<DeltaEfficiencyPanel />);
  await clickScan(user);
  expect(await screen.findByText('1 of 1 folder needs a new reference')).toBeInTheDocument();
  expect(screen.getByText('cached')).toBeInTheDocument();
});

// R38-5: the help text names the sign that the Verify chip shows (a minus sign = smaller with DeltaGlider).
test('the Verify help text describes the sign of the chip: minus = DeltaGlider helps', async () => {
  http.on('GET', GET, json(result('db-archive', [report('db-archive', 'nightly/', 'poor')])));
  http.on('POST', '/_/api/admin/diagnostics/delta-efficiency/verify', json({
    bucket: 'db-archive', prefix: 'nightly/', reference_bytes: 1000, deltas: 5, passthrough_count: 0,
    total_original_bytes: 5000, total_stored_bytes: 1000, true_savings_bytes: 4000, compression_ratio: 0.8, per_delta: [],
  }));
  const user = userEvent.setup();
  renderWithQuery(<DeltaEfficiencyPanel />);
  await clickScan(user);
  await user.click(await screen.findByRole('button', { name: 'Verify true savings for nightly/' }));
  expect(await screen.findByText('−80.0%')).toBeInTheDocument();
  const help = screen.getByText(/This is a fast proxy metric/).parentElement as HTMLElement;
  expect(help).toHaveTextContent(/A minus sign \(−\d+%\) means the prefix is smaller with DeltaGlider/);
  expect(help).toHaveTextContent(/A plus sign \(\+\d+%\) means the prefix would be smaller without DeltaGlider/);
  expect(help).not.toHaveTextContent(/positive/);
});
