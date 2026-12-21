// R10-3: a failed listing is read again as soon as a backend answers again, not at the next 60 s tick.
import { act, waitFor } from '@testing-library/react';
import { beforeEach, expect, test, vi } from 'vitest';
import { renderHookWithQuery } from '../test/render';

const s3 = vi.hoisted(() => ({ calls: 0, fail: true }));
vi.mock('../s3client', () => ({
  hasCredentials: () => true,
  getBucket: () => 'releases',
  setBucket: () => {},
  invalidateListBucketsCache: () => {},
  listObjects: () => {
    s3.calls += 1;
    return s3.fail ? Promise.reject(new Error('Backend does not answer')) : Promise.resolve({ objects: [], folders: [], isTruncated: false });
  },
}));

import { noteBackendRecovered } from '../backendRecovery';
import { useObjectListing } from '../browser/useObjectListing';

const NONE: string[] = [];
const reconcile = vi.fn();
const clearSelection = vi.fn();

function mount() {
  return renderHookWithQuery(() => useObjectListing({ bucket: 'releases', prefix: '', active: true, writablePrefixes: NONE, reconcile, clearSelection }));
}

beforeEach(() => {
  s3.calls = 0;
  s3.fail = true;
});

test('a failed listing is read again when a backend answers again', async () => {
  const view = mount();
  await waitFor(() => expect(view.result.current.error).not.toBeNull());
  expect(s3.calls).toBe(1);
  s3.fail = false;
  act(() => noteBackendRecovered());
  await waitFor(() => expect(view.result.current.error).toBeNull());
  expect(s3.calls).toBe(2);
});

test('no extra listing when the listing did not fail, or before any recovery', async () => {
  s3.fail = false;
  const view = mount();
  await waitFor(() => expect(view.result.current.loading).toBe(false));
  const before = s3.calls;
  act(() => noteBackendRecovered());
  view.rerender();
  await act(async () => {});
  expect(s3.calls).toBe(before);
});
