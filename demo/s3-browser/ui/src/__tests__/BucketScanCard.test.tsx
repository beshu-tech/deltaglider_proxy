/**
 * BucketScanCard reads the scan totals through the shared usage query
 * (`GET /usage`): totals, the idle state, a best-effort failure, the
 * 30 s poll, and a scan whose end refreshes the totals.
 */
import { act, screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { useState, type ReactNode } from 'react';
import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import { json, mockFetch } from '../test/fetchMock';
import { renderWithQuery } from '../test/render';
import { bucketUsage, prefixUsage, usageScan } from '../test/usage';

vi.mock('../s3client', () => ({
  listBuckets: async () => ['releases', 'db-archive', 'downloads'].map((name) => ({ name, creationDate: '' })),
}));

import BucketScanCard from '../components/BucketScanCard';

const STATUS = '/_/api/admin/usage';
const RELEASES = '/_/api/admin/usage/releases';
const scan = (objects: number) => usageScan({ object_count: objects, logical_bytes: 1000, stored_bytes: 100, reference_bytes: 0, job_id: 5 });
const scanned = (bucket: string, objects: number) => bucketUsage(bucket, { scan: scan(objects) });
const PROGRESS = { job_id: 5, status: 'running', objects: 3, original_bytes: 1000, stored_bytes: 100, pages_done: 1, started_at: '2026-10-30T09:00:00Z' };
const RUNNING = prefixUsage('releases', '', { running: PROGRESS, last_run: { job_id: 5, status: 'running' } });

function WithActions() {
  const [actions, setActions] = useState<ReactNode>(null);
  return (
    <>
      <div>{actions}</div>
      <BucketScanCard onRenderActions={setActions} />
    </>
  );
}

let http: ReturnType<typeof mockFetch>;
beforeEach(() => {
  http = mockFetch();
});
afterEach(() => {
  vi.useRealTimers();
  vi.unstubAllGlobals();
});

test('shows the persisted totals and the buckets not measured yet', async () => {
  http.on('GET', STATUS, json({ buckets: [scanned('releases', 1234)] }));
  renderWithQuery(<BucketScanCard />);
  expect(await screen.findByText('1,234')).toBeInTheDocument();
  expect(await screen.findByText(/2 of 3 buckets not measured yet/)).toBeInTheDocument();
});

test('no scan yet shows the idle call to action', async () => {
  http.on('GET', STATUS, json({ buckets: [] }));
  renderWithQuery(<BucketScanCard />);
  expect(await screen.findByText('No scans yet')).toBeInTheDocument();
  expect(await screen.findByText(/walk all 3 buckets/)).toBeInTheDocument();
});

test('a failed status read is not fatal', async () => {
  http.on('GET', STATUS, json({ error: 'scan store unreadable' }, 500));
  renderWithQuery(<BucketScanCard />);
  await waitFor(() => expect(http.callsTo('GET', STATUS)).toHaveLength(1));
  expect(await screen.findByText('No scans yet')).toBeInTheDocument();
  expect(screen.queryByText(/scan store unreadable/)).toBeNull();
});

test('the totals refresh every 30 s', async () => {
  vi.useFakeTimers({ shouldAdvanceTime: true });
  let objects = 10;
  http.on('GET', STATUS, () => json({ buckets: [scanned('releases', objects)] }));
  renderWithQuery(<BucketScanCard />);
  await screen.findByText('10');
  objects = 20;
  await act(() => vi.advanceTimersByTimeAsync(30_100));
  expect(await screen.findByText('20')).toBeInTheDocument();
});

test('Run full scan starts the first bucket; its end refreshes the totals', async () => {
  let done = false;
  http.on('GET', STATUS, () => json({ buckets: done ? [scanned('releases', 77)] : [] }));
  http.on('GET', RELEASES, () =>
    json(done ? prefixUsage('releases', '', { scan: scan(77), last_run: { job_id: 5, status: 'completed' } }) : RUNNING),
  );
  // The queue goes on to the next buckets; their runs end at once.
  http.on('GET', /^\/_\/api\/admin\/usage\/(db-archive|downloads)$/, json(prefixUsage('db-archive', '', { last_run: { job_id: 5, status: 'completed' } })));
  http.on('POST', '/_/api/admin/jobs', json({ job_id: 5, id: 'maintenance:5' }, 202));
  const user = userEvent.setup();
  renderWithQuery(<WithActions />);
  const run = await screen.findByRole('button', { name: /Run full scan/ });
  await waitFor(() => expect(run).toBeEnabled());
  await user.click(run);
  await waitFor(() => expect(http.callsTo('POST', '/_/api/admin/jobs')).toHaveLength(1));
  expect(http.callsTo('POST', '/_/api/admin/jobs')[0].body).toEqual({ kind: 'scan', params: { bucket: 'releases' } });
  expect(await screen.findByText(/objects scanned/)).toBeInTheDocument();
  done = true;
  expect(await screen.findByText('77')).toBeInTheDocument();
  expect(http.callsTo('GET', STATUS).length).toBeGreaterThanOrEqual(2);
});

test('Stop cancels the scan job that runs', async () => {
  http.on('GET', STATUS, json({ buckets: [] }));
  http.on('GET', RELEASES, json(RUNNING));
  http.on('POST', '/_/api/admin/jobs', json({ job_id: 5, id: 'maintenance:5' }, 202));
  http.on('POST', '/_/api/admin/jobs/maintenance%3A5/cancel', json({}));
  const user = userEvent.setup();
  renderWithQuery(<WithActions />);
  const run = await screen.findByRole('button', { name: /Run full scan/ });
  await waitFor(() => expect(run).toBeEnabled());
  await user.click(run);
  await user.click(await screen.findByRole('button', { name: /Stop/ }));
  await waitFor(() => expect(http.callsTo('POST', '/_/api/admin/jobs/maintenance%3A5/cancel')).toHaveLength(1));
});

// UX harvest C52: "0 buckets ready to scan" showed before the data arrived (the idle hint names the bucket count).
test('a skeleton, not zero figures, until the scans are read', async () => {
  let release!: () => void;
  const gate = new Promise<void>((r) => (release = r));
  http.on('GET', STATUS, async () => {
    await gate;
    return json({ buckets: [] });
  });
  renderWithQuery(<BucketScanCard />);
  expect(await screen.findByRole('status', { name: 'Loading scans' })).toBeInTheDocument();
  expect(screen.queryByText(/walk all/)).toBeNull();
  release();
  expect(await screen.findByText(/walk all 3 buckets/)).toBeInTheDocument();
});
