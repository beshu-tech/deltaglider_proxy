/** R39-6: an upload that has started never reports "queued", also before its first part ends. */
import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import { json, mockFetch } from '../test/fetchMock';
import { initFromSession, uploadObject } from '../s3client';
import type { UploadTelemetry } from '../uploadTelemetry';

beforeEach(async () => {
  const http = mockFetch();
  http.on('GET', '/_/api/admin/session/s3-credentials', json({ endpoint: 'http://proxy.test', region: 'us-east-1', access_key_id: 'ak', secret_access_key: 'sk', bucket: 'releases' }));
  http.on('PUT', /^\/releases/, () => new Response('<Error><Code>AccessDenied</Code></Error>', { status: 403, headers: { 'content-type': 'application/xml' } }));
  await initFromSession();
});
afterEach(() => vi.unstubAllGlobals());

test('the first telemetry of a started upload says uploading, with 0%', async () => {
  const seen: UploadTelemetry[] = [];
  await uploadObject('a.bin', new Blob(['x']), { bucket: 'releases', onTelemetry: (t) => seen.push(t) }).catch(() => {});
  expect(seen[0]).toMatchObject({ status: 'uploading', percent: 0, loadedBytes: 0 });
  expect(seen.map((t) => t.status)).not.toContain('queued');
});
