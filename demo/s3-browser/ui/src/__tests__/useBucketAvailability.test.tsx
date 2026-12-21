// R3-10: a bucket that the list flags unavailable shows "backend does not answer" at once, while the probe still waits.
import { act, renderHook, waitFor } from '@testing-library/react';
import { expect, test, vi } from 'vitest';

const probe = vi.hoisted(() => ({ release: null as null | (() => void), asked: 0 }));
vi.mock('../s3client', () => ({
  probeBucket: () => new Promise<void>((resolve) => { probe.asked += 1; probe.release = resolve; }),
}));

import { useBucketAvailability } from '../hooks/useBucketAvailability';

test('flagged: unavailable at once; the probe answer then wins', async () => {
  const { result } = renderHook(() => useBucketAvailability('qa-scratch', true, true));
  expect(result.current.state).toBe('unavailable');
  probe.release?.();
  await waitFor(() => expect(result.current.state).toBe('reachable'));
});

test('not flagged: checking until the probe answers', () => {
  const { result } = renderHook(() => useBucketAvailability('qa-scratch', true, false));
  expect(result.current.state).toBe('checking');
});

// R8-15: an account whose rules reach no part of the bucket asks nothing; the bucket is missing for it.
test('noAccess: missing at once, no probe sent', () => {
  probe.asked = 0;
  const { result } = renderHook(() => useBucketAvailability('releases', true, false, true));
  expect(result.current.state).toBe('missing');
  expect(probe.asked).toBe(0);
});

test('Try Again: busy while the probe runs, then the time of the answer (UX r8 #7)', async () => {
  const { result } = renderHook(() => useBucketAvailability('qa-scratch', true, true));
  expect(result.current.busy).toBe(true);
  expect(result.current.checkedAt).toBeNull();
  probe.release?.();
  await waitFor(() => expect(result.current.busy).toBe(false));
  const first = result.current.checkedAt;
  expect(first).toBeGreaterThan(0);
  act(() => result.current.recheck());
  await waitFor(() => expect(result.current.busy).toBe(true));
  // The time of the last answer stays while the next one is asked.
  expect(result.current.checkedAt).toBe(first);
  probe.release?.();
  await waitFor(() => expect(result.current.busy).toBe(false));
});
