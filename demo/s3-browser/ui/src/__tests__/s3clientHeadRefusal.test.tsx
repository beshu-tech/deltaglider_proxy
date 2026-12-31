/** R60-4: a HEAD refused by a `reject` rule has no body; its text rides in a header, and the details pane asks once. */
import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import { plainError } from '../plainError';
import { headOpened } from '../objectExists';
import { json, mockFetch } from '../test/fetchMock';
import { initFromSession } from '../s3client';

let http: ReturnType<typeof mockFetch>;
beforeEach(async () => {
  http = mockFetch();
  http.on('GET', '/_/api/admin/session/s3-credentials', json({ endpoint: 'http://proxy.test', region: 'us-east-1', access_key_id: 'ak', secret_access_key: 'sk', bucket: 'releases' }));
  http.on('HEAD', /^\/releases\/app\.zip/, () => new Response(null, { status: 503, headers: { 'x-deltaglider-reject-message': 'Planned%20maintenance%20%E2%80%A6%20back%20at%2010%3A00', 'retry-after': '5' } }));
  await initFromSession();
});
afterEach(() => vi.unstubAllGlobals());

test('the details HEAD of a refused object sends one request and names the rule text', async () => {
  const err = await headOpened({ key: 'app.zip', lastModified: '2026-12-01T10:00:00.000Z' }, 'releases', false).catch((e: unknown) => e);
  expect(http.calls.filter((c) => c.method === 'HEAD')).toHaveLength(1);
  expect(plainError(err, 'The details cannot be read.').text).toBe('Planned maintenance … back at 10:00.');
});
