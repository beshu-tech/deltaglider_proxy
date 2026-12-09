// A component may catch the unmatched-request error, so the stub also records it for setup.ts.
import { afterEach, expect, test, vi } from 'vitest';
import { json, mockFetch, takeUnmatchedRequests } from '../test/fetchMock';

afterEach(() => vi.unstubAllGlobals());

test('an unmatched request rejects and stays on the list after the caller caught it', async () => {
  mockFetch().on('GET', '/known', json({}));
  await fetch('/known');
  await fetch('/_/api/admin/missing?x=1').catch(() => undefined);
  expect(takeUnmatchedRequests()).toEqual(['GET /_/api/admin/missing?x=1']);
  expect(takeUnmatchedRequests()).toEqual([]);
});
