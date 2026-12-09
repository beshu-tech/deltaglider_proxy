/**
 * AnalyticsSection reads the shared bucket-scans query: coverage, the idle
 * state, a best-effort failure, and the re-attach to a scan that kept
 * running on the server while the page was closed.
 */
import { screen, waitFor } from '@testing-library/react';
import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import { json, mockFetch } from '../test/fetchMock';
import { renderWithQuery } from '../test/render';

vi.mock('../s3client', () => ({
  listBuckets: async () => ['releases', 'db-archive', 'downloads'].map((name) => ({ name, creationDate: '' })),
}));

import AnalyticsSection from '../components/AnalyticsSection';

const STATUS = '/_/api/admin/diagnostics/scan/status';
const result = (bucket: string) => ({
  bucket, total_objects: 10, total_original_bytes: 1000, total_stored_bytes: 100, savings_percentage: 90,
  total_reference_bytes: 0, started_at: '2026-10-30T09:00:00Z', completed_at: '2026-10-30T09:01:00Z',
  duration_ms: 60_000, estimated: false, job_id: 1,
});

let http: ReturnType<typeof mockFetch>;
beforeEach(() => {
  http = mockFetch();
  http.on('GET', '/_/api/admin/usage/buckets', json({ buckets: [] }));
});
afterEach(() => vi.unstubAllGlobals());

test('shows how many buckets the cached scans cover', async () => {
  http.on('GET', STATUS, json({ buckets: { releases: result('releases') }, running: {} }));
  renderWithQuery(<AnalyticsSection config={null} />);
  expect(await screen.findByText(/1 of 3 scanned/)).toBeInTheDocument();
  expect(http.callsTo('POST', '/_/api/admin/jobs')).toEqual([]);
});

test('no scan yet reads as none of the buckets scanned', async () => {
  http.on('GET', STATUS, json({ buckets: {}, running: {} }));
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
  const running = {
    bucket: 'db-archive', job_id: 9, status: 'running', objects: 5, original_bytes: 0, stored_bytes: 0,
    pages_done: 1, started_at: '',
  };
  http.on('GET', STATUS, (req) =>
    req.path.includes('?bucket=')
      ? json({ state: 'running', ...running, last_run: { job_id: 9, status: 'running' } })
      : json({ buckets: {}, running: { 'db-archive': running } }),
  );
  http.on('POST', '/_/api/admin/jobs', json({ job_id: 9, id: 'maintenance:9' }, 202));
  renderWithQuery(<AnalyticsSection config={null} />);
  // The start joins the active scan of the bucket; its status is polled.
  await waitFor(() => expect(http.callsTo('POST', '/_/api/admin/jobs')).toHaveLength(1));
  expect(http.callsTo('POST', '/_/api/admin/jobs')[0].body).toEqual({ kind: 'scan', params: { bucket: 'db-archive' } });
  await waitFor(() => expect(http.calls.some((c) => c.path.endsWith('status?bucket=db-archive'))).toBe(true));
});

// UX harvest C12: "Scan 3 buckets", "Scan missing (3)" and "Re-scan all"
// were three buttons for one walk.
test('with no scan, the page offers one scan action', async () => {
  http.on('GET', STATUS, json({ buckets: {}, running: {} }));
  renderWithQuery(<AnalyticsSection config={null} />);
  await screen.findByText(/0 of 3 scanned/);
  expect(screen.queryByRole('button', { name: /Re-scan all/ })).toBeNull();
  expect(screen.queryByRole('button', { name: /Scan missing/ })).toBeNull();
});

test('once a scan exists, the bucket list offers Re-scan all', async () => {
  http.on('GET', STATUS, json({ buckets: { releases: result('releases') }, running: {} }));
  renderWithQuery(<AnalyticsSection config={null} />);
  await screen.findByText(/1 of 3 scanned/);
  expect(screen.getByRole('button', { name: /Re-scan all/ })).toBeInTheDocument();
  expect(screen.queryByRole('button', { name: /Scan missing/ })).toBeNull();
});
