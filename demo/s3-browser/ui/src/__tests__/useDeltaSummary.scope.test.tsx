/**
 * UX harvest D16 (browse): after a bucket switch the header kept the previous
 * bucket's "26% smaller · 7.6 MB saved" pill under the new bucket's name
 * while the new summary loaded. A summary is shown only for its own folder.
 */
import { renderHook, waitFor } from '@testing-library/react';
import { expect, test, vi } from 'vitest';

const getUsage = vi.hoisted(() => vi.fn());
vi.mock('../adminApi', () => ({ getUsage }));

import { useDeltaSummary } from '../browser/useDeltaSummary';
import { prefixUsage, usageScan } from '../test/usage';

const response = (bucket: string) =>
  prefixUsage(bucket, '', { scan: usageScan({ logical_bytes: 1000, stored_bytes: 740, savings_percentage: 26 }) });

test('a bucket switch never shows the previous bucket summary', async () => {
  getUsage.mockImplementation(async (bucket: string) => (bucket === 'releases' ? response('releases') : new Promise(() => {})));
  const { result, rerender } = renderHook(
    ({ bucket }) => useDeltaSummary({ bucket, prefix: '', active: true, connected: true, adminSession: true, trigger: 0 }),
    { initialProps: { bucket: 'releases' } },
  );
  await waitFor(() => expect(result.current?.savingsPct).toBe(26));
  rerender({ bucket: 'media' });
  expect(result.current).toBeNull();
});

test('a folder that no scan measured shows no summary, and the read starts no scan', async () => {
  getUsage.mockResolvedValue(prefixUsage('releases', 'v2/'));
  const { result } = renderHook(() =>
    useDeltaSummary({ bucket: 'releases', prefix: 'v2/', active: true, connected: true, adminSession: true, trigger: 0 }),
  );
  await waitFor(() => expect(getUsage).toHaveBeenCalledWith('releases', 'v2/', expect.anything()));
  expect(result.current).toBeNull();
});
