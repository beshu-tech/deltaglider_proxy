import { screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { useState } from 'react';
import { RouterProvider } from 'react-aria-components';
import { beforeEach, expect, test, vi } from 'vitest';
import { ToastProvider } from '../kit/Toast';
import { CompressionView } from '../next/CompressionPage';
import { json, mockFetch } from '../test/fetchMock';
import { renderWithQuery } from '../test/render';

const GET = /^\/_\/api\/admin\/diagnostics\/delta-efficiency\?/;
const VERIFY = '/_/api/admin/diagnostics/delta-efficiency/verify';
const report = (prefix: string, efficiency: string, over: Record<string, unknown> = {}) => ({
  bucket: 'db-archive', prefix, deltas: 5, passthrough: 0, reference_bytes: 1000, total_delta_bytes: 4000,
  total_original_bytes: 5000, median_delta_bytes: 800, max_delta_bytes: 900, savings_bytes: 0,
  efficiency, ratio_median: 0.8, original_size_estimated: true, explanation: 'The reference is stale', ...over,
});
const result = (reports: unknown[], over: Record<string, unknown> = {}) => ({
  bucket: 'db-archive', scanned_deltaspaces: 4, reported_deltaspaces: reports.length, min_deltas: 3, reports,
  computed_at: '2026-10-30T10:00:00Z', cached: false, ...over,
});

let http: ReturnType<typeof mockFetch>;
const gets = () => http.calls.filter((c) => c.method === 'GET' && GET.test(c.path));

function Page({ start = '' }: { start?: string }) {
  const [search, setSearch] = useState(start);
  return (
    <RouterProvider navigate={vi.fn()}>
      <ToastProvider>
        <CompressionView search={search} navigate={(u) => setSearch(u.includes('?') ? u.slice(u.indexOf('?')) : '')} onSessionExpired={vi.fn()} />
      </ToastProvider>
    </RouterProvider>
  );
}
const view = (start?: string) => renderWithQuery(<Page start={start} />);

beforeEach(() => {
  http = mockFetch();
  http.on('GET', '/_/api/admin/buckets', json({ buckets: [{ name: 'releases' }, { name: 'db-archive' }] }));
});

test('nothing is fetched until Scan is pressed; the empty state says so', async () => {
  view();
  expect(await screen.findByRole('heading', { name: 'No Scan Yet' })).toBeInTheDocument();
  expect(gets()).toHaveLength(0);
});

test('Scan reads the first bucket in sort order; the result shows headline, verdicts and folders', async () => {
  http.on('GET', GET, json(result([report('nightly/', 'poor'), report('daily/', 'excellent', { ratio_median: 0.02 })])));
  const user = userEvent.setup();
  view();
  await user.click(await screen.findByRole('button', { name: 'Scan' }));
  expect(await screen.findByText('1 of 2 folders needs a new reference')).toBeInTheDocument();
  expect(gets()[0].path).toContain('bucket=db-archive');
  expect(gets()[0].path).toContain('min_deltas=3');
  expect(screen.getByRole('heading', { name: 'Verdicts' })).toBeInTheDocument();
  expect(screen.getByText('nightly/')).toBeInTheDocument();
  expect(screen.getByRole('button', { name: 'Re-Scan' })).toBeInTheDocument();
});

test('Regressions only hides the healthy folders', async () => {
  http.on('GET', GET, json(result([report('nightly/', 'poor'), report('daily/', 'excellent')])));
  const user = userEvent.setup();
  view();
  await user.click(await screen.findByRole('button', { name: 'Scan' }));
  await screen.findByText('daily/');
  await user.click(screen.getByRole('checkbox', { name: /Regressions only/ }));
  expect(screen.queryByText('daily/')).toBeNull();
  expect(screen.getByText('nightly/')).toBeInTheDocument();
});

test('Verify sends one POST for the folder and shows the true saving', async () => {
  http.on('GET', GET, json(result([report('nightly/', 'poor')])));
  http.on('POST', VERIFY, json({ bucket: 'db-archive', prefix: 'nightly/', reference_bytes: 1000, deltas: 5, passthrough_count: 0, total_original_bytes: 10_000, total_stored_bytes: 4000, true_savings_bytes: 6000, compression_ratio: 0.6, per_delta: [] }));
  const user = userEvent.setup();
  view();
  await user.click(await screen.findByRole('button', { name: 'Scan' }));
  await user.click(await screen.findByRole('button', { name: /^Verify nightly\// }));
  expect(await screen.findByText(/Verified with 5 HEAD requests/)).toBeInTheDocument();
  expect(screen.getByText(/DeltaGlider saves .* in this folder/)).toBeInTheDocument();
  expect(http.callsTo('POST', VERIFY)[0].body).toEqual({ bucket: 'db-archive', prefix: 'nightly/' });
});

test('a failed Verify names the failure on the row and keeps the other rows', async () => {
  http.on('GET', GET, json(result([report('nightly/', 'poor'), report('daily/', 'good')])));
  http.on('POST', VERIFY, json({ error: 'boom' }, 500));
  const user = userEvent.setup();
  view();
  await user.click(await screen.findByRole('button', { name: 'Scan' }));
  await user.click(await screen.findByRole('button', { name: /^Verify nightly\// }));
  expect(await screen.findByText(/Verify failed/)).toBeInTheDocument();
  expect(screen.getByText('daily/')).toBeInTheDocument();
});

test('a 202 scan_failed is an error with Retry, which starts a new scan job', async () => {
  http.on('GET', GET, json({ bucket: 'db-archive', min_deltas: 3, scanning: false, status: 'scan_failed', error: 'The backend refused the listing' }, 202));
  http.on('POST', '/_/api/admin/jobs', json({ job_id: 7 }, 202));
  const user = userEvent.setup();
  view();
  await user.click(await screen.findByRole('button', { name: 'Scan' }));
  expect(await screen.findByRole('heading', { name: 'The Scan Result Cannot Be Loaded' })).toBeInTheDocument();
  expect(screen.getByText(/The backend refused the listing/)).toBeInTheDocument();
  await user.click(screen.getByRole('button', { name: 'Retry' }));
  await waitFor(() => expect(http.callsTo('POST', '/_/api/admin/jobs')).toHaveLength(1));
  expect(http.callsTo('POST', '/_/api/admin/jobs')[0].body).toEqual({ kind: 'scan', params: { bucket: 'db-archive', what: 'delta_efficiency' } });
});

test('a running scan shows its progress', async () => {
  http.on('GET', GET, json({ bucket: 'db-archive', min_deltas: 3, scanning: true, status: 'scan_running', listed_keys: 2000 }, 202));
  const user = userEvent.setup();
  view();
  await user.click(await screen.findByRole('button', { name: 'Scan' }));
  expect(await screen.findByText('Scanning: 2,000 objects listed…')).toBeInTheDocument();
});

test('no folder to report names the bucket and the minimum', async () => {
  http.on('GET', GET, json(result([])));
  const user = userEvent.setup();
  view();
  await user.click(await screen.findByRole('button', { name: 'Scan' }));
  expect(await screen.findByRole('heading', { name: 'No Folder to Report' })).toBeInTheDocument();
  expect(screen.getByText(/No folder in db-archive has 3 or more deltas/)).toBeInTheDocument();
});

test('an invalid minimum shows its error once touched and keeps Scan off; nothing is fetched', async () => {
  const user = userEvent.setup();
  view();
  const field = await screen.findByRole('textbox', { name: 'Minimum Deltas per Folder' });
  await user.clear(field);
  await user.type(field, '0');
  await user.tab();
  expect(await screen.findByRole('alert')).toHaveTextContent(/whole number between 1 and 1,000/);
  expect(screen.getByRole('button', { name: 'Scan' })).toBeDisabled();
  expect(gets()).toHaveLength(0);
});

test('a typed minimum goes to the scan', async () => {
  http.on('GET', GET, json(result([report('nightly/', 'poor')], { min_deltas: 10 })));
  const user = userEvent.setup();
  view();
  const field = await screen.findByRole('textbox', { name: 'Minimum Deltas per Folder' });
  await user.clear(field);
  await user.type(field, '10');
  await user.click(screen.getByRole('button', { name: 'Scan' }));
  await screen.findByText('nightly/');
  expect(gets()[0].path).toContain('min_deltas=10');
});

test('the bucket choice is in the URL and the scan reads that bucket', async () => {
  http.on('GET', GET, json(result([report('nightly/', 'poor')], { bucket: 'releases' })));
  const user = userEvent.setup();
  view('?bucket=releases');
  await user.click(await screen.findByRole('button', { name: 'Scan' }));
  await waitFor(() => expect(gets()).toHaveLength(1));
  expect(gets()[0].path).toContain('bucket=releases');
  expect(within(screen.getByRole('combobox', { name: 'Bucket' })).getByRole('option', { name: 'releases', selected: true })).toBeInTheDocument();
});
