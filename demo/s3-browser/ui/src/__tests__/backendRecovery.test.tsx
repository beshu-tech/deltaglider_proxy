// R10-3 (r11): one signal for "a backend answers again"; every reader of availability follows it.
import { act, renderHook, waitFor } from '@testing-library/react';
import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { beforeEach, expect, test, vi } from 'vitest';
import type { BucketInfo } from '../types';
import type { DownBackend } from '../backendHealth';

const state = vi.hoisted(() => ({
  down: [] as DownBackend[],
  invalidated: 0,
  lists: 0,
  flagged: false,
  failProbe: true,
  probes: 0,
}));
vi.mock('../queries/backends', () => ({ useDownBackends: () => state.down, BACKENDS_TROUBLE_REFRESH_MS: 10, BUCKET_REPROBE_MS: 10 }));
vi.mock('../s3client', () => ({
  invalidateListBucketsCache: () => {
    state.invalidated += 1;
  },
  listBuckets: () => {
    state.lists += 1;
    return Promise.resolve(state.flagged ? [{ name: 'qa-recover', creationDate: '', unavailable: 'unreachable' }] : ([] as BucketInfo[]));
  },
  probeBucket: () => {
    state.probes += 1;
    return state.failProbe ? Promise.reject({ $metadata: { httpStatusCode: 503 } }) : Promise.resolve();
  },
}));

import { noteBackendRecovered, useBackendRecoveryWatch, useRecoveryEpoch } from '../backendRecovery';
import { useBucketAvailability } from '../hooks/useBucketAvailability';
import { useBucketList } from '../next/useBucketList';

const down: DownBackend[] = [{ name: 'minio', status: 'unreachable' }];

beforeEach(() => {
  state.down = [];
  state.invalidated = 0;
  state.lists = 0;
  state.flagged = false;
  state.failProbe = true;
  state.probes = 0;
});

test('the watch notes a recovery when the backends stop being down, once', () => {
  state.down = down;
  const view = renderHook(() => ({ epoch: useRecoveryEpoch(), watch: useBackendRecoveryWatch(true) }));
  const start = view.result.current.epoch;
  view.rerender();
  expect(view.result.current.epoch).toBe(start);
  state.down = [];
  view.rerender();
  expect(view.result.current.epoch).toBe(start + 1);
  expect(state.invalidated).toBe(1);
  view.rerender();
  expect(view.result.current.epoch).toBe(start + 1);
});

test('the watch notes nothing when no backend was down', () => {
  const view = renderHook(() => ({ epoch: useRecoveryEpoch(), watch: useBackendRecoveryWatch(true) }));
  const start = view.result.current.epoch;
  view.rerender();
  expect(view.result.current.epoch).toBe(start);
});

test('the bucket list is read again at a recovery', async () => {
  const view = renderHook(() => useBucketList(true));
  await waitFor(() => expect(view.result.current.buckets).not.toBeNull());
  const before = state.lists;
  act(() => noteBackendRecovered());
  await waitFor(() => expect(state.lists).toBe(before + 1));
});

test('a list with a flagged bucket is read again until no flag is left', async () => {
  state.flagged = true;
  const view = renderHook(() => useBucketList(true));
  await waitFor(() => expect(view.result.current.buckets?.[0]?.unavailable).toBe('unreachable'));
  await waitFor(() => expect(state.lists).toBeGreaterThan(2));
  state.flagged = false;
  await waitFor(() => expect(view.result.current.buckets).toEqual([]));
  const settled = state.lists;
  await new Promise((r) => setTimeout(r, 60));
  expect(state.lists).toBe(settled);
});

test('an unavailable bucket is asked again on its own; the first answer notes the recovery', async () => {
  const view = renderHook(() => ({ epoch: useRecoveryEpoch(), a: useBucketAvailability('qa-recover', true, true) }));
  await waitFor(() => expect(view.result.current.a.state).toBe('unavailable'));
  const asked = state.probes;
  const epoch = view.result.current.epoch;
  // Silent repeats: still "unavailable", never "checking", while the backend stays down.
  await waitFor(() => expect(state.probes).toBeGreaterThan(asked + 1));
  expect(view.result.current.a.busy).toBe(false);
  expect(view.result.current.epoch).toBe(epoch);
  state.failProbe = false;
  await waitFor(() => expect(view.result.current.a.state).toBe('reachable'));
  expect(view.result.current.epoch).toBeGreaterThan(epoch);
});

// The lists that hold bucket flags follow the one signal (a new one is added to this list).
test('every holder of a bucket list reads the recovery epoch', () => {
  for (const file of ['components/Sidebar.tsx', 'next/useBucketList.ts']) {
    expect(readFileSync(join(__dirname, '..', file), 'utf8'), file).toContain('useRecoveryEpoch');
  }
});
