/**
 * The Backends page shows live health: the list refetches on its own, so a
 * backend that the server marks unhealthy turns red without a reload.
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
import { BACKENDS_REFRESH_MS, BACKENDS_TROUBLE_REFRESH_MS, useBackends } from '../queries/backends';

afterEach(() => {
  vi.useRealTimers();
  getBackends.mockReset();
  queryClient.clear();
});

describe('useBackends', () => {
  test('refetches every BACKENDS_REFRESH_MS', async () => {
    vi.useFakeTimers({ shouldAdvanceTime: true });
    getBackends
      .mockResolvedValueOnce({ backends: [{ name: 'hetzner-fsn1', health: { status: 'healthy' } }] })
      .mockResolvedValue({ backends: [{ name: 'hetzner-fsn1', health: { status: 'unreachable' } }] });
    const { result } = renderHookWithQuery(() => useBackends());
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
    const { result } = renderHookWithQuery(() => useBackends(), queryClient);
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
});
