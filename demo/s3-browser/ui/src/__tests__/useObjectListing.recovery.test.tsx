// R10-3: a failed listing is read again as soon as the backends stop being down, not at the next 60 s tick.
import { act, waitFor } from '@testing-library/react';
import { beforeEach, expect, test, vi } from 'vitest';
import { renderHookWithQuery } from '../test/render';
import type { DownBackend } from '../backendHealth';

const s3 = vi.hoisted(() => ({ calls: 0, fail: true, down: [] as DownBackend[] }));
vi.mock('../s3client', () => ({
  hasCredentials: () => true,
  getBucket: () => 'releases',
  setBucket: () => {},
  listObjects: () => {
    s3.calls += 1;
    return s3.fail ? Promise.reject(new Error('Backend does not answer')) : Promise.resolve({ objects: [], folders: [], isTruncated: false });
  },
}));
vi.mock('../queries/backends', () => ({ useDownBackends: () => s3.down }));

import { useObjectListing } from '../browser/useObjectListing';

const NONE: string[] = [];
const reconcile = vi.fn();
const clearSelection = vi.fn();
const down: DownBackend[] = [{ name: 'hetzner', status: 'unreachable' }];

function mount() {
  return renderHookWithQuery(() =>
    useObjectListing({ bucket: 'releases', prefix: '', active: true, adminSession: true, writablePrefixes: NONE, reconcile, clearSelection }),
  );
}

beforeEach(() => {
  s3.calls = 0;
  s3.fail = true;
  s3.down = [];
});

test('a failed listing is read again when the backend turns reachable', async () => {
  s3.down = down;
  const view = mount();
  await waitFor(() => expect(view.result.current.error).not.toBeNull());
  expect(s3.calls).toBe(1);
  s3.fail = false;
  s3.down = [];
  view.rerender();
  await waitFor(() => expect(view.result.current.error).toBeNull());
  expect(s3.calls).toBe(2);
});

test('no extra listing while a backend is still down, or when the listing did not fail', async () => {
  s3.down = down;
  const view = mount();
  await waitFor(() => expect(view.result.current.error).not.toBeNull());
  view.rerender();
  await act(async () => {});
  expect(s3.calls).toBe(1);
  s3.fail = false;
  const ok = mount();
  await waitFor(() => expect(ok.result.current.loading).toBe(false));
  const before = s3.calls;
  s3.down = down;
  ok.rerender();
  s3.down = [];
  ok.rerender();
  await act(async () => {});
  expect(s3.calls).toBe(before);
});
