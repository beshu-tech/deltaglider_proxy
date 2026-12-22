/** R13-4: a background listing tick sends one request while the backend answers 503; a listing a person waits for keeps the SDK retries. */
import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import { json, mockFetch } from '../test/fetchMock';
import { initFromSession, listObjects } from '../s3client';

let requests = 0;
beforeEach(async () => {
  requests = 0;
  const http = mockFetch();
  http.on('GET', '/_/api/admin/session/s3-credentials', json({ endpoint: 'http://proxy.test', region: 'us-east-1', access_key_id: 'ak', secret_access_key: 'sk', bucket: 'releases' }));
  http.on('GET', /^\/releases\/?\?/, () => {
    requests += 1;
    return new Response('<Error><Code>ServiceUnavailable</Code><Message>down</Message></Error>', { status: 503, headers: { 'content-type': 'application/xml' } });
  });
  await initFromSession();
});
afterEach(() => vi.unstubAllGlobals());

test('a tick lists once', async () => {
  await expect(listObjects('releases', '', 1, true)).rejects.toBeTruthy();
  expect(requests).toBe(1);
});

test('a listing a person waits for is tried again by the SDK', async () => {
  await expect(listObjects('releases', '')).rejects.toBeTruthy();
  expect(requests).toBeGreaterThan(1);
});
