/**
 * UX harvest C17: the header's "Bucket total … N objects" stayed stale after
 * a bulk copy into another bucket. The end of every bulk run reloads the
 * totals of each bucket it wrote to.
 */
import { act } from '@testing-library/react';
import { afterEach, expect, test, vi } from 'vitest';
import { qk } from '../queries/keys';
import { json, mockFetch } from '../test/fetchMock';
import { renderHookWithQuery } from '../test/render';

vi.mock('../s3client', () => ({
  getBucket: () => 'releases',
  listDirectKeys: async () => ({ keys: [], truncated: false }),
}));

import { useBulkActions } from '../browser/useBulkActions';
import { objectRowKey } from '../rowKey';

afterEach(() => vi.unstubAllGlobals());

test('a copy reloads the totals of the source and the destination bucket', async () => {
  const http = mockFetch();
  // The destination holds nothing yet: the run checks it before it writes.
  http.on('GET', '/_/api/admin/objects/list', json({ keys: [], truncated: false }));
  http.on('POST', '/_/api/admin/jobs', json({ job_id: 4, id: 'maintenance:4' }, 202));
  const job = { id: 4, kind: 'copy', status: 'completed', objects_done: 1, objects_failed: 0, objects_skipped: 0 };
  http.on('GET', '/_/api/admin/objects/jobs/4', json({ job, failures: [] }));
  const { result, client } = renderHookWithQuery(() =>
    useBulkActions({ selectedKeys: new Set([objectRowKey('builds/app.zip')]), clearSelection: () => {}, refresh: () => {}, mutate: () => {} }),
  );
  const invalidate = vi.spyOn(client, 'invalidateQueries');
  await act(async () => {
    await result.current.bulkCopy('archive', 'old/');
  });
  const keys = invalidate.mock.calls.map(([f]) => JSON.stringify(f?.queryKey));
  expect(keys).toContain(JSON.stringify(qk.bucketUsage('releases')));
  expect(keys).toContain(JSON.stringify(qk.bucketUsage('archive')));
  expect(keys).toContain(JSON.stringify(qk.bucketScans.usage()));
});

// R7-1: the "Bucket total" line reads the census, so a move and a delete reload it too.
test('a move and a delete reload the bucket totals the header shows', async () => {
  const http = mockFetch();
  http.on('GET', '/_/api/admin/objects/list', json({ keys: [], truncated: false }));
  http.on('POST', '/_/api/admin/jobs', json({ job_id: 5, id: 'maintenance:5' }, 202));
  const job = { id: 5, kind: 'move', status: 'completed', objects_done: 1, objects_failed: 0, objects_skipped: 0 };
  http.on('GET', '/_/api/admin/objects/jobs/5', json({ job, failures: [] }));
  const { result, client } = renderHookWithQuery(() =>
    useBulkActions({ selectedKeys: new Set([objectRowKey('builds/app.zip')]), clearSelection: () => {}, refresh: () => {}, mutate: () => {} }),
  );
  const invalidate = vi.spyOn(client, 'invalidateQueries');
  const census = JSON.stringify(qk.bucketScans.usage());
  const seen = () => invalidate.mock.calls.map(([f]) => JSON.stringify(f?.queryKey));
  await act(async () => {
    await result.current.bulkMove('archive', 'old/');
  });
  expect(seen()).toContain(census);
  invalidate.mockClear();
  await act(async () => {
    await result.current.bulkDelete();
  });
  expect(seen()).toContain(census);
});
