// R10-3 (r11): one signal for "a backend answers again"; every reader of availability follows it.
import { act, renderHook, waitFor } from '@testing-library/react';
import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { beforeEach, expect, test, vi } from 'vitest';
import type { BucketInfo } from '../types';
import type { BackendInfo } from '../adminApi';

const state = vi.hoisted(() => ({
  /** The answer of GET /backends: null until it came. */
  backends: [] as unknown[] | null,
  /** The buckets that a list flags. */
  flags: [] as unknown[],
  invalidated: 0,
  lists: 0,
  flagged: false,
  failProbe: true,
  probes: 0,
}));
vi.mock('../queries/backends', () => ({
  useBackendsPoll: () => ({ data: state.backends ? { backends: state.backends } : undefined }),
  FLAGGED_RELOAD_MS: 10,
  FLAGGED_FAST_RELOADS: 3,
  FLAGGED_IDLE_RELOAD_MS: 600_000,
  BUCKET_REPROBE_MS: 10,
  BUCKET_SLOW_REPROBE_MS: 600_000,
}));
vi.mock('../queries/bucketScans', () => ({ useUnavailableBuckets: () => state.flags }));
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
import { queryClient } from '../queries/client';
import { qk } from '../queries/keys';

const answer = (status: 'healthy' | 'unreachable') => [{ name: 'minio', health: { status } }] as unknown as BackendInfo[];
const flag = [{ name: 'qa-recover', creationDate: '', unavailable: 'unreachable', backend: { backendName: 'minio' } }];

beforeEach(() => {
  queryClient.clear();
  state.backends = answer('healthy');
  state.flags = [];
  state.invalidated = 0;
  state.lists = 0;
  state.flagged = false;
  state.failProbe = true;
  state.probes = 0;
});

test('the watch notes a recovery when the backends stop being down, once', () => {
  state.backends = answer('unreachable');
  const view = renderHook(() => ({ epoch: useRecoveryEpoch(), watch: useBackendRecoveryWatch(true) }));
  const start = view.result.current.epoch;
  view.rerender();
  expect(view.result.current.epoch).toBe(start);
  state.backends = answer('healthy');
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

test('a health that says healthy while a list still flags a bucket is one recovery, not one per read (R12-2)', () => {
  state.flags = flag;
  const view = renderHook(() => useBackendRecoveryWatch(true));
  view.rerender();
  view.rerender();
  expect(state.invalidated).toBe(1);
  // The flag clears and a new outage shows: the watch notes the next end of it again.
  state.flags = [];
  view.rerender();
  state.backends = answer('unreachable');
  view.rerender();
  state.backends = answer('healthy');
  view.rerender();
  expect(state.invalidated).toBe(2);
});

test('the watch notes nothing before the first health answer came', () => {
  state.backends = null;
  state.flags = flag;
  renderHook(() => useBackendRecoveryWatch(true));
  expect(state.invalidated).toBe(0);
});

test('the bucket list is read again at a recovery', async () => {
  const view = renderHook(() => useBucketList(true));
  await waitFor(() => expect(view.result.current.buckets).not.toBeNull());
  const before = state.lists;
  act(() => noteBackendRecovered());
  await waitFor(() => expect(state.lists).toBe(before + 1));
});

test('a list with a flagged bucket is read again a few times, then left alone until a recovery (R12-1)', async () => {
  state.flagged = true;
  const view = renderHook(() => useBucketList(true));
  await waitFor(() => expect(view.result.current.buckets?.[0]?.unavailable).toBe('unreachable'));
  // The first read and FLAGGED_FAST_RELOADS (3) more.
  await waitFor(() => expect(state.lists).toBe(4));
  await new Promise((r) => setTimeout(r, 120));
  expect(state.lists).toBe(4);
  // The recovery gives a fresh budget; the server has cleared the flag by then.
  state.flagged = false;
  act(() => noteBackendRecovered());
  await waitFor(() => expect(view.result.current.buckets).toEqual([]));
  const settled = state.lists;
  await new Promise((r) => setTimeout(r, 120));
  expect(state.lists).toBe(settled);
});

test('a recovery that still shows a flag gives the list a fresh budget of reads', async () => {
  state.flagged = true;
  const view = renderHook(() => useBucketList(true));
  await waitFor(() => expect(state.lists).toBe(4));
  act(() => noteBackendRecovered());
  await waitFor(() => expect(state.lists).toBe(8));
  await new Promise((r) => setTimeout(r, 120));
  expect(state.lists).toBe(8);
  expect(view.result.current.buckets?.[0]?.unavailable).toBe('unreachable');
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

test('a session that polls backend health probes an unavailable bucket slowly (R12-1)', async () => {
  queryClient.setQueryData(qk.backends.list(), { backends: [] });
  const view = renderHook(() => useBucketAvailability('qa-recover', true, true));
  await waitFor(() => expect(view.result.current.state).toBe('unavailable'));
  const asked = state.probes;
  await new Promise((r) => setTimeout(r, 120));
  expect(state.probes).toBe(asked);
});

// The lists that hold bucket flags follow the one signal (a new one is added to this list).
test('every holder of a bucket list reads the recovery epoch', () => {
  for (const file of ['components/Sidebar.tsx', 'next/useBucketList.ts']) {
    expect(readFileSync(join(__dirname, '..', file), 'utf8'), file).toContain('useRecoveryEpoch');
  }
});
