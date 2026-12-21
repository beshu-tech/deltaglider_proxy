/** R9-3: a check that a person waits for (Try Again, Test Connection) makes one request, however the SDK would retry a 503. */
import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import { json, mockFetch } from '../test/fetchMock';
import { initFromSession, probeBucket, testConnection } from '../s3client';

let http: ReturnType<typeof mockFetch>;
beforeEach(async () => {
  http = mockFetch();
  http.on('GET', '/_/api/admin/session/s3-credentials', json({ endpoint: 'http://proxy.test', region: 'us-east-1', access_key_id: 'ak', secret_access_key: 'sk', bucket: 'releases' }));
  http.on('HEAD', /^\/releases/, () => new Response(null, { status: 503 }));
  http.on('GET', /^\/\?/, () => new Response('<Error><Code>ServiceUnavailable</Code></Error>', { status: 503, headers: { 'content-type': 'application/xml' } }));
  http.on('GET', '/', () => new Response('<Error><Code>ServiceUnavailable</Code></Error>', { status: 503, headers: { 'content-type': 'application/xml' } }));
  await initFromSession();
});
afterEach(() => vi.unstubAllGlobals());

test('Try Again on a down backend sends one HeadBucket request', async () => {
  await expect(probeBucket('releases')).rejects.toBeDefined();
  expect(http.calls.filter((c) => c.method === 'HEAD')).toHaveLength(1);
});

test('Test Connection on a down backend sends one ListBuckets request', async () => {
  const out = await testConnection('http://proxy.test', 'ak', 'sk');
  expect(out.ok).toBe(false);
  expect(http.calls.filter((c) => c.method === 'GET' && !c.path.includes('/_/api'))).toHaveLength(1);
});
