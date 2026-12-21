// R3-10: a bucket that the list flags unavailable shows "backend does not answer" at once, while the probe still waits.
import { renderHook, waitFor } from '@testing-library/react';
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
