/** An upload to a throttled backend says so while the SDK tries again (R31-6). The real s3client runs through mockFetch. */
import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import { json, mockFetch } from '../test/fetchMock';
import { initFromSession, isBusyAnswer, uploadObject, type UploadTelemetry } from '../s3client';
import { uploadRowStatus } from '../next/uploadsView';
import { BACKEND_BUSY_TEXT } from '../uploadOutcome';

let http: ReturnType<typeof mockFetch>;

beforeEach(async () => {
  http = mockFetch();
  http.on('GET', '/_/api/admin/session/s3-credentials', json({
    endpoint: 'http://proxy.test', region: 'us-east-1', access_key_id: 'ak', secret_access_key: 'sk', bucket: 'releases',
  }));
  await initFromSession();
});
afterEach(() => vi.unstubAllGlobals());

const slowDown = () => new Response(
  '<Error><Code>SlowDown</Code><Message>Please reduce your request rate.</Message></Error>',
  { status: 503, headers: { 'content-type': 'application/xml' } },
);

test('only a throttle answer counts as busy', () => {
  expect(isBusyAnswer({ $metadata: { httpStatusCode: 503 } })).toBe(true);
  expect(isBusyAnswer({ name: 'SlowDown' })).toBe(true);
  expect(isBusyAnswer({ name: 'AccessDenied', $metadata: { httpStatusCode: 403 } })).toBe(false);
  expect(isBusyAnswer(new TypeError('Failed to fetch'))).toBe(false);
  expect(isBusyAnswer(null)).toBe(false);
});

test('a refused attempt is reported as busy, and the retry that works ends it', async () => {
  let puts = 0;
  http.on('PUT', /^\/releases\/a\.txt/, () => (++puts === 1 ? slowDown() : new Response('', { status: 200, headers: { etag: '"e"' } })));
  const seen: UploadTelemetry[] = [];
  await uploadObject('a.txt', new TextEncoder().encode('hello').buffer as ArrayBuffer, { bucket: 'releases', onTelemetry: (t) => seen.push(t) });
  expect(puts).toBe(2);
  const busy = seen.findIndex((t) => t.busy);
  expect(busy).toBeGreaterThan(0);
  expect(seen[busy].status).toBe('uploading');
  expect(seen[seen.length - 1]).toMatchObject({ status: 'success', busy: false });
});

test('an upload that is never refused is never busy', async () => {
  http.on('PUT', /^\/releases\/b\.txt/, new Response('', { status: 200, headers: { etag: '"e"' } }));
  const seen: UploadTelemetry[] = [];
  await uploadObject('b.txt', new TextEncoder().encode('hello').buffer as ArrayBuffer, { bucket: 'releases', onTelemetry: (t) => seen.push(t) });
  expect(seen.some((t) => t.busy)).toBe(false);
});

test('the next row says the backend is busy instead of Waiting', () => {
  const row = { id: '1', key: 'a.txt', status: 'queued' as const, percent: 0, transferredBytes: 0, totalBytes: 5, error: undefined, retry: undefined, partsKept: undefined };
  expect(uploadRowStatus(row, new Set())).toBe('Waiting');
  expect(uploadRowStatus({ ...row, busy: true }, new Set())).toBe(BACKEND_BUSY_TEXT);
  expect(BACKEND_BUSY_TEXT).toBe('The backend is busy. The upload tries again.');
});
