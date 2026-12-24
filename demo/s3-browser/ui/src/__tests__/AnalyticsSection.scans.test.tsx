/**
 * AnalyticsSection reads the shared usage query (`GET /usage`): coverage, the idle
 * state, a best-effort failure, and the re-attach to a scan that kept
 * running on the server while the page was closed.
 */
import { screen, waitFor } from '@testing-library/react';
import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import { json, mockFetch } from '../test/fetchMock';
import { renderWithQuery } from '../test/render';
import { bucketUsage, prefixUsage, usageScan } from '../test/usage';

vi.mock('../s3client', () => ({
  listBuckets: async () => ['releases', 'db-archive', 'downloads'].map((name) => ({ name, creationDate: '' })),
}));

import AnalyticsSection from '../components/AnalyticsSection';

const STATUS = '/_/api/admin/usage';
const scanned = (bucket: string) =>
  bucketUsage(bucket, { scan: usageScan({ object_count: 10, logical_bytes: 1000, stored_bytes: 100, reference_bytes: 0 }) });

let http: ReturnType<typeof mockFetch>;
beforeEach(() => {
  http = mockFetch();
});
afterEach(() => vi.unstubAllGlobals());

test('shows how many buckets the cached scans cover', async () => {
  http.on('GET', STATUS, json({ buckets: [scanned('releases')] }));
  renderWithQuery(<AnalyticsSection config={null} />);
  expect(await screen.findByText(/1 of 3 scanned/)).toBeInTheDocument();
  expect(http.callsTo('POST', '/_/api/admin/jobs')).toEqual([]);
});

test('no scan yet reads as none of the buckets scanned', async () => {
  http.on('GET', STATUS, json({ buckets: [] }));
  renderWithQuery(<AnalyticsSection config={null} />);
  expect(await screen.findByText(/0 of 3 scanned/)).toBeInTheDocument();
});

test('a failed status read is not fatal', async () => {
  http.on('GET', STATUS, json({ error: 'scan store unreadable' }, 500));
  renderWithQuery(<AnalyticsSection config={null} />);
  await waitFor(() => expect(http.callsTo('GET', STATUS)).toHaveLength(1));
  expect(await screen.findByText(/0 of 3 scanned/)).toBeInTheDocument();
});

test('a scan still running on the server is followed again', async () => {
  const running = { job_id: 9, status: 'running', objects: 5, original_bytes: 0, stored_bytes: 0, pages_done: 1, started_at: '' };
  http.on('GET', STATUS, json({ buckets: [bucketUsage('db-archive', { running })] }));
  http.on('GET', '/_/api/admin/usage/db-archive', json(prefixUsage('db-archive', '', { running, last_run: { job_id: 9, status: 'running' } })));
  http.on('POST', '/_/api/admin/jobs', json({ job_id: 9, id: 'maintenance:9' }, 202));
  renderWithQuery(<AnalyticsSection config={null} />);
  // The start joins the active scan of the bucket; its usage is polled.
  await waitFor(() => expect(http.callsTo('POST', '/_/api/admin/jobs')).toHaveLength(1));
  expect(http.callsTo('POST', '/_/api/admin/jobs')[0].body).toEqual({ kind: 'scan', params: { bucket: 'db-archive' } });
  await waitFor(() => expect(http.callsTo('GET', '/_/api/admin/usage/db-archive').length).toBeGreaterThan(0));
});

// UX harvest C12: "Scan 3 buckets", "Scan missing (3)" and "Rescan all"
// were three buttons for one walk.
test('with no scan, the page offers one scan action', async () => {
  http.on('GET', STATUS, json({ buckets: [] }));
  renderWithQuery(<AnalyticsSection config={null} />);
  await screen.findByText(/0 of 3 scanned/);
  expect(screen.queryByRole('button', { name: /Rescan all/ })).toBeNull();
  expect(screen.queryByRole('button', { name: /Scan missing/ })).toBeNull();
});

test('once a scan exists, the bucket list offers Rescan all', async () => {
  http.on('GET', STATUS, json({ buckets: [scanned('releases')] }));
  renderWithQuery(<AnalyticsSection config={null} />);
  await screen.findByText(/1 of 3 scanned/);
  expect(screen.getByRole('button', { name: /Rescan all/ })).toBeInTheDocument();
  expect(screen.queryByRole('button', { name: /Scan missing/ })).toBeNull();
});

// P7: the bucket card is the one "Storage and savings" view: one age, one Rescan.
test('a scanned bucket card shows one age and one Rescan that scans only that bucket', async () => {
  http.on('GET', STATUS, json({ buckets: [scanned('releases')] }));
  http.on('POST', '/_/api/admin/jobs', json({ job_id: 3, id: 'maintenance:3' }, 202));
  http.on('GET', '/_/api/admin/usage/releases', json(prefixUsage('releases', '', { last_run: { job_id: 3, status: 'running' } })));
  renderWithQuery(<AnalyticsSection config={null} />);
  expect(await screen.findByText('Storage and savings')).toBeInTheDocument();
  await screen.findByRole('button', { name: /^Rescan releases$/ });
  const age = screen.getAllByText(/ ago$/).filter((el) => / · scanned .+\sago$/.test(el.parentElement?.textContent ?? ''));
  expect(age).toHaveLength(1);
  expect(age[0]).toHaveAttribute('title', expect.stringMatching(/^[A-Z][a-z]{2} \d{1,2}, \d{4}, .+ [AP]M .+$/));
  expect(screen.getAllByRole('button', { name: /^Rescan releases$/ })).toHaveLength(1);
  expect(screen.queryByRole('button', { name: /^Rescan db-archive$/ })).toBeNull();
  screen.getByRole('button', { name: /^Rescan releases$/ }).click();
  await waitFor(() => expect(http.callsTo('POST', '/_/api/admin/jobs')).toHaveLength(1));
  expect(http.callsTo('POST', '/_/api/admin/jobs')[0].body).toEqual({ kind: 'scan', params: { bucket: 'releases' } });
});
