/**
 * The Backends page shows live health: the one poller (`useBackendsPoll`) refetches on its own, so a
 * backend that the server marks unhealthy turns red without a reload; a reader (`useBackends`) never polls.
 */
import { waitFor } from '@testing-library/react';
import { afterEach, describe, expect, test, vi } from 'vitest';
import { renderHookWithQuery } from '../test/render';

const getBackends = vi.fn();
vi.mock('../adminApi', () => ({
  getBackends: () => getBackends(),
  getBucketOrigins: async () => ({ buckets: [] }),
}));

import { noteBackendTrouble } from '../backendTrouble';
import { queryClient } from '../queries/client';
import { BACKENDS_REFRESH_MS, BACKENDS_TROUBLE_REFRESH_MS, backendsRefreshMs, useBackends, useBackendsPoll } from '../queries/backends';
import type { BackendInfo } from '../adminApi';
import type { BucketInfo } from '../types';

afterEach(() => {
  vi.useRealTimers();
  getBackends.mockReset();
  queryClient.clear();
});

describe('the backends poll', () => {
  test('refetches every BACKENDS_REFRESH_MS', async () => {
    vi.useFakeTimers({ shouldAdvanceTime: true });
    getBackends
      .mockResolvedValueOnce({ backends: [{ name: 'hetzner-fsn1', health: { status: 'healthy' } }] })
      .mockResolvedValue({ backends: [{ name: 'hetzner-fsn1', health: { status: 'unreachable' } }] });
    const { result } = renderHookWithQuery(() => useBackendsPoll(true));
    await waitFor(() => expect(result.current.data).toBeDefined());
    expect(getBackends).toHaveBeenCalledTimes(1);
    await vi.advanceTimersByTimeAsync(BACKENDS_REFRESH_MS + 10);
    await waitFor(() =>
      expect(result.current.data?.backends[0].health?.status).toBe('unreachable'),
    );
  });

  test('a failed request shows trouble: the list is read again at once and then every BACKENDS_TROUBLE_REFRESH_MS (UX r8 #3)', async () => {
    vi.useFakeTimers({ shouldAdvanceTime: true });
    getBackends.mockResolvedValue({ backends: [{ name: 'minio', health: { status: 'healthy' } }] });
    const { result } = renderHookWithQuery(() => useBackendsPoll(true), queryClient);
    await waitFor(() => expect(result.current.data).toBeDefined());
    expect(getBackends).toHaveBeenCalledTimes(1);
    getBackends.mockResolvedValue({ backends: [{ name: 'minio', health: { status: 'unreachable' } }] });
    noteBackendTrouble();
    await waitFor(() => expect(result.current.data?.backends[0].health?.status).toBe('unreachable'));
    const after = getBackends.mock.calls.length;
    await vi.advanceTimersByTimeAsync(BACKENDS_TROUBLE_REFRESH_MS * 2 + 50);
    expect(getBackends.mock.calls.length).toBeGreaterThan(after);
    expect(BACKENDS_TROUBLE_REFRESH_MS).toBeLessThan(BACKENDS_REFRESH_MS);
  });

  test('any number of readers beside the poller still cost one request per step (R12-1)', async () => {
    vi.useFakeTimers({ shouldAdvanceTime: true });
    getBackends.mockResolvedValue({ backends: [{ name: 'minio', health: { status: 'unreachable' } }] });
    const { result } = renderHookWithQuery(() => {
      const poll = useBackendsPoll(true);
      useBackends();
      useBackends();
      useBackends({ enabled: true });
      return poll;
    }, queryClient);
    await waitFor(() => expect(result.current.data).toBeDefined());
    const start = getBackends.mock.calls.length;
    await vi.advanceTimersByTimeAsync(BACKENDS_TROUBLE_REFRESH_MS * 5 + 50);
    expect(getBackends.mock.calls.length - start).toBe(5);
  });

  test('readers alone never poll', async () => {
    vi.useFakeTimers({ shouldAdvanceTime: true });
    getBackends.mockResolvedValue({ backends: [{ name: 'minio', health: { status: 'healthy' } }] });
    const { result } = renderHookWithQuery(() => useBackends(), queryClient);
    await waitFor(() => expect(result.current.data).toBeDefined());
    await vi.advanceTimersByTimeAsync(BACKENDS_REFRESH_MS * 3);
    expect(getBackends).toHaveBeenCalledTimes(1);
  });
});

describe('backendsRefreshMs', () => {
  const backend = (status: 'healthy' | 'unreachable') => ({ name: 'minio', health: { status } }) as unknown as BackendInfo;
  const flaggedBucket = { name: 'b', creationDate: '', unavailable: 'unreachable', backend: { backendName: 'minio' } } as unknown as BucketInfo;

  test.each([
    ['healthy, nothing flagged', [backend('healthy')], [], false, BACKENDS_REFRESH_MS],
    ['a backend that does not answer', [backend('unreachable')], [], false, BACKENDS_TROUBLE_REFRESH_MS],
    ['health healthy, a bucket flagged (R12-2)', [backend('healthy')], [flaggedBucket], false, BACKENDS_TROUBLE_REFRESH_MS],
    ['a request has just failed', [backend('healthy')], [], true, BACKENDS_TROUBLE_REFRESH_MS],
  ])('%s', (_name, backends, flagged, trouble, expected) => {
    expect(backendsRefreshMs(backends, flagged, trouble)).toBe(expected);
  });
});
