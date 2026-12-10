/**
 * A scan that cannot read the size of some objects keeps the counter, and
 * its snapshot says `estimated: true`. The chip says so, and Rescan starts a
 * scan job of the bucket and follows it.
 */
import { screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, expect, test, vi } from 'vitest';
import { json, mockFetch } from '../test/fetchMock';
import { renderWithQuery } from '../test/render';
import { prefixUsage, usageScan } from '../test/usage';
import BucketUsageChip from '../components/BucketUsageChip';

afterEach(() => vi.unstubAllGlobals());

const counter = {
  object_count: 7, logical_bytes: 700, stored_bytes: 70,
  savings_percentage: 90, last_scan_at: 1_760_000_000, never_scanned: false,
};

function routes() {
  const http = mockFetch();
  http.on('GET', '/_/api/admin/buckets', json({ buckets: [{ name: 'releases' }] }));
  http.on('GET', '/_/api/admin/config', json({ bucket_policies: {} }));
  return http;
}

test('an estimated scan shows "≈" and says that the counter was kept', async () => {
  const http = routes();
  http.on('GET', '/_/api/admin/usage/releases', json(prefixUsage('releases', '', {
    ...counter, scan: usageScan({ estimated: true, object_count: 5, logical_bytes: 500 }),
  })));
  renderWithQuery(<BucketUsageChip bucket="releases" canAdmin />);
  expect(await screen.findByLabelText('estimated')).toHaveTextContent('≈');
  const chip = screen.getByTitle(/kept the running total/);
  expect(chip.getAttribute('title')).toMatch(/5 objects/);
});

test('Rescan starts a scan job of the bucket and reads the bucket until the scan ends', async () => {
  const http = routes();
  let reads = 0;
  http.on('GET', '/_/api/admin/usage/releases', () => {
    reads += 1;
    const running = reads === 2 ? { job_id: 4, status: 'running', objects: 3, original_bytes: 300, stored_bytes: 30, pages_done: 1, started_at: '' } : null;
    return json(prefixUsage('releases', '', { ...counter, running }));
  });
  http.on('POST', '/_/api/admin/jobs', json({ job_id: 4, id: 'maintenance:4' }, 202));
  renderWithQuery(<BucketUsageChip bucket="releases" canAdmin />);
  await userEvent.click(await screen.findByRole('button', { name: /Rescan bucket releases/ }));
  const start = http.callsTo('POST', '/_/api/admin/jobs');
  expect(start).toHaveLength(1);
  expect(start[0].body).toEqual({ kind: 'scan', params: { bucket: 'releases' } });
  await waitFor(() => expect(reads).toBeGreaterThanOrEqual(3));
  await waitFor(() => expect(screen.getByRole('button', { name: /Rescan bucket releases/ })).toBeEnabled());
  expect(screen.queryByLabelText('estimated')).toBeNull();
});
