// R3-10: a bucket that the list flags unavailable shows "backend does not answer" at once, while the probe still waits.
import { renderHook, waitFor } from '@testing-library/react';
import { expect, test, vi } from 'vitest';

const probe = vi.hoisted(() => ({ release: null as null | (() => void) }));
vi.mock('../s3client', () => ({
  probeBucket: () => new Promise<void>((resolve) => { probe.release = resolve; }),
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
