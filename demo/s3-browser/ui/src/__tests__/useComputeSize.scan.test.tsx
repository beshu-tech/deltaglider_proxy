/**
 * Compute size of a folder starts (or joins) a `scan` job of the folder and
 * follows its run through `GET /usage/{bucket}?prefix=`: the size comes from
 * the scan that the run kept, and a run that ends otherwise shows why.
 */
import { act, waitFor } from '@testing-library/react';
import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import { json, mockFetch } from '../test/fetchMock';
import { renderHookWithQuery } from '../test/render';
import { prefixUsage, usageScan } from '../test/usage';

vi.mock('../s3client', () => ({ getBucket: () => 'releases' }));

import useComputeSize from '../useComputeSize';

const USAGE = '/_/api/admin/usage/releases';
let http: ReturnType<typeof mockFetch>;
beforeEach(() => {
  http = mockFetch();
  http.on('POST', '/_/api/admin/jobs', json({ job_id: 12, id: 'maintenance:12' }, 202));
  Object.defineProperty(document, 'hidden', { configurable: true, value: false });
  vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'], shouldAdvanceTime: true });
});
afterEach(() => {
  vi.useRealTimers();
  vi.unstubAllGlobals();
});

async function poll() {
  await act(async () => {
    await vi.advanceTimersByTimeAsync(2100);
  });
}

test('a click starts a folder scan and shows the size that its run kept', async () => {
  let done = false;
  http.on('GET', USAGE, () =>
    json(
      done
        ? prefixUsage('releases', 'v2/', {
            scan: usageScan({ prefix: 'v2/', object_count: 4, logical_bytes: 4096, job_id: 12 }),
            last_run: { job_id: 12, status: 'completed' },
          })
        : prefixUsage('releases', 'v2/', {
            running: { job_id: 12, status: 'running', objects: 2, original_bytes: 2048, stored_bytes: 10, pages_done: 1, started_at: '' },
            last_run: { job_id: 12, status: 'running' },
          }),
    ),
  );
  const { result } = renderHookWithQuery(() => useComputeSize());
  act(() => result.current.compute('v2/'));
  await waitFor(() => expect(http.callsTo('POST', '/_/api/admin/jobs')).toHaveLength(1));
  expect(http.callsTo('POST', '/_/api/admin/jobs')[0].body).toEqual({ kind: 'scan', params: { bucket: 'releases', prefix: 'v2/' } });

  await poll();
  await waitFor(() => expect(result.current.sizes['v2/']?.progress?.totalSize).toBe(2048));
  expect(result.current.sizes['v2/']?.progress?.done).toBe(false);
  expect(new URLSearchParams(http.callsTo('GET', USAGE)[0].path.split('?')[1]).get('prefix')).toBe('v2/');

  done = true;
  await poll();
  await waitFor(() => expect(result.current.sizes['v2/']?.progress?.done).toBe(true));
  expect(result.current.sizes['v2/']).toMatchObject({
    loading: false,
    error: null,
    progress: { totalSize: 4096, totalFiles: 4, bound: 'exact', scannedAt: '2026-12-01T00:01:00Z' },
  });
});

test('a failed run stops with its note', async () => {
  http.on('GET', USAGE, json(prefixUsage('releases', 'v2/', { last_run: { job_id: 12, status: 'failed', note: 'listing failed: SlowDown' } })));
  const { result } = renderHookWithQuery(() => useComputeSize());
  act(() => result.current.compute('v2/'));
  await poll();
  await waitFor(() => expect(result.current.sizes['v2/']?.error).toBe('The size scan stopped: listing failed: SlowDown'));
  expect(result.current.sizes['v2/']?.loading).toBe(false);
});

test('autoPopulate shows the kept sizes of the listed folders and starts no scan', async () => {
  http.on('GET', USAGE, json(prefixUsage('releases', '', {
    children: [usageScan({ prefix: 'v1/', logical_bytes: 10, estimated: true }), usageScan({ prefix: 'old/', logical_bytes: 99 })],
  })));
  const { result } = renderHookWithQuery(() => useComputeSize());
  await act(() => result.current.autoPopulate('', ['v1/', 'v2/']));
  expect(result.current.sizes['v1/']?.progress).toMatchObject({ totalSize: 10, bound: 'about' });
  expect(result.current.sizes['v2/']).toBeUndefined();
  expect(result.current.sizes['old/']).toBeUndefined();
  expect(http.callsTo('POST', '/_/api/admin/jobs')).toHaveLength(0);
});
