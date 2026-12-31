/** R57-2: a download that a reject or deny rule refuses fails on the page; the browser's downloader would cancel it in silence. */
import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import { json, mockFetch } from '../test/fetchMock';
import { plainError } from '../plainError';
import { getDownloadUrl, initFromSession } from '../s3client';

let http: ReturnType<typeof mockFetch>;
const xml = (status: number, code: string, message: string) =>
  new Response(`<Error><Code>${code}</Code><Message>${message}</Message></Error>`, { status, headers: { 'content-type': 'application/xml' } });

beforeEach(async () => {
  http = mockFetch();
  http.on('GET', '/_/api/admin/session/s3-credentials', json({ endpoint: 'http://proxy.test', region: 'us-east-1', access_key_id: 'ak', secret_access_key: 'sk', bucket: 'releases' }));
  await initFromSession();
});
afterEach(() => vi.unstubAllGlobals());

test('a reject rule: the refusal names the file, the status and the reason', async () => {
  http.on('HEAD', /^\/releases\/dir0\/f3\.txt/, () => new Response(null, { status: 451 }));
  http.on('GET', /^\/releases\/dir0\/f3\.txt/, () => xml(451, 'Rejected', 'Legal hold'));
  const err = await getDownloadUrl('dir0/f3.txt', 'releases', 'f3.txt').catch((e: unknown) => e);
  expect(err).toBeInstanceOf(Error);
  expect(plainError(err, 'The download cannot start').text).toBe('The proxy refused the download of “f3.txt” (451): Legal hold.');
});

test('a deny rule: the page says the account has no permission', async () => {
  http.on('HEAD', /^\/releases\/f\.txt/, () => new Response(null, { status: 403 }));
  http.on('GET', /^\/releases\/f\.txt/, () => xml(403, 'AccessDenied', 'Access denied'));
  const err = await getDownloadUrl('f.txt', 'releases', 'f.txt').catch((e: unknown) => e);
  expect(plainError(err, 'The download cannot start').text).toBe('You do not have permission to do this. Ask an administrator for access.');
});

test('a served object gives the signed link, and no GET is sent for the check', async () => {
  http.on('HEAD', /^\/releases\/f\.txt/, () => new Response(null, { status: 200, headers: { 'content-length': '1' } }));
  const url = await getDownloadUrl('f.txt', 'releases', 'f.txt');
  expect(url).toContain('X-Amz-Signature=');
  expect(http.calls.filter((c) => c.method === 'GET' && c.path.startsWith('/releases'))).toHaveLength(0);
});

test('a HEAD that a rule refuses while the GET is served still gives the link', async () => {
  http.on('HEAD', /^\/releases\/f\.txt/, () => new Response(null, { status: 403 }));
  http.on('GET', /^\/releases\/f\.txt/, () => new Response('x', { status: 206 }));
  expect(await getDownloadUrl('f.txt', 'releases', 'f.txt')).toContain('X-Amz-Signature=');
});

test('R58-1: a download sends one HEAD first, and it bypasses the browser cache', async () => {
  http.on('HEAD', /^\/releases\/f\.txt/, () => new Response(null, { status: 200, headers: { 'content-length': '1' } }));
  await getDownloadUrl('f.txt', 'releases', 'f.txt');
  const heads = http.calls.filter((c) => c.method === 'HEAD' && c.path.startsWith('/releases'));
  expect(heads).toHaveLength(1);
  expect(heads[0].cache).toBe('no-store');
});
