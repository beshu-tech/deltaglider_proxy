/**
 * A single delete from the inspector drops the row and decrements the
 * bucket pill locally (P8.6): no new listing. The 60 s refresh reconciles.
 */
import { act, waitFor } from '@testing-library/react';
import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import { json, mockFetch } from '../test/fetchMock';
import { prefixUsage } from '../test/usage';
import { renderHookWithQuery } from '../test/render';
import { qk } from '../queries/keys';

const s3 = vi.hoisted(() => ({
  lists: 0,
  /** The folder as the backend lists it now. */
  keys: [] as string[],
  /** When set, a listing reads the folder, then waits for this. */
  gate: null as null | Promise<void>,
}));
vi.mock('../s3client', () => ({
  hasCredentials: () => true,
  getBucket: () => 'releases',
  setBucket: () => {},
  listObjects: async () => {
    s3.lists++;
    const snap = [...s3.keys];
    if (s3.gate) await s3.gate;
    return {
      objects: snap.map((k) => ({
        key: `builds/${k}`, size: 100, lastModified: '', etag: '', storageType: 'delta', storedSize: 10, headers: {},
      })),
      folders: [],
      isTruncated: false,
    };
  },
}));

import useS3Browser from '../useS3Browser';

beforeEach(() => {
  s3.lists = 0;
  s3.keys = ['a.zip', 'b.zip', 'c.zip'];
  s3.gate = null;
  const http = mockFetch();
  http.on('GET', '/_/api/admin/usage/releases', json(prefixUsage('releases')));
  http.on('GET', '/_/api/admin/backends', json({ backends: [], default_backend: null }));
  Object.defineProperty(document, 'hidden', { configurable: true, value: false });
});
afterEach(() => vi.unstubAllGlobals());

test('the row goes and the pill counts one object less, with no new listing', async () => {
  const view = renderHookWithQuery(() =>
    useS3Browser({ bucket: 'releases', prefix: 'builds/', q: '', object: '', navigateUrl: () => {}, adminSession: true }),
  );
  await waitFor(() => expect(view.result.current.objects).toHaveLength(3));
  const usage = { bucket: 'releases', object_count: 3, logical_bytes: 300, stored_bytes: 130, savings_percentage: 50, last_scan_at: null, never_scanned: false };
  view.client.setQueryData(qk.bucketUsage('releases'), usage);

  act(() => view.result.current.removeObject('builds/b.zip'));

  expect(view.result.current.objects.map((o) => o.key)).toEqual(['builds/a.zip', 'builds/c.zip']);
  expect(view.result.current.headCache['builds/b.zip']).toBeUndefined();
  expect(view.client.getQueryData(qk.bucketUsage('releases'))).toMatchObject({
    object_count: 2, logical_bytes: 200, stored_bytes: 120,
  });
  await act(async () => {
    await new Promise((r) => setTimeout(r, 50));
  });
  expect(s3.lists).toBe(1);
});

// A listing read before the DELETE but answered after it still has the key.
// It used to commit over the local removal, and the deleted row came back
// until the next 60 s tick (QA pass, step 1: "five.txt" stayed shown).
test('a listing in flight when the row goes does not bring it back', async () => {
  const view = renderHookWithQuery(() =>
    useS3Browser({ bucket: 'releases', prefix: 'builds/', q: '', object: '', navigateUrl: () => {}, adminSession: true }),
  );
  await waitFor(() => expect(view.result.current.objects).toHaveLength(3));

  let release!: () => void;
  s3.gate = new Promise<void>((r) => { release = r; });
  act(() => view.result.current.mutate()); // reads a, b, c; answers later
  await waitFor(() => expect(s3.lists).toBe(2));

  s3.keys = ['a.zip', 'c.zip']; // the DELETE
  s3.gate = null;
  act(() => view.result.current.removeObject('builds/b.zip'));
  await act(async () => {
    release();
    await new Promise((r) => setTimeout(r, 50));
  });

  expect(view.result.current.objects.map((o) => o.key)).toEqual(['builds/a.zip', 'builds/c.zip']);
  expect(view.result.current.refreshing).toBe(false);
});
