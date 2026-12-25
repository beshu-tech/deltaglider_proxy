/**
 * A cancelled multipart upload: the browser sends AbortMultipartUpload itself
 * and reads the answer, so a refused abort is not shown as "nothing stays".
 * The real s3client runs through mockFetch (the AWS SDK's browser build).
 */
import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import { json, mockFetch } from '../test/fetchMock';
import { initFromSession, uploadObject, type UploadTelemetry } from '../s3client';

let http: ReturnType<typeof mockFetch>;
const MIB = 1024 * 1024;

// jsdom's Blob has no stream(), which lib-storage reads a browser File with.
const blobProto = Blob.prototype as { stream?: (this: Blob) => ReadableStream<Uint8Array> };
if (!blobProto.stream) {
  blobProto.stream = function stream(this: Blob) {
    return new ReadableStream<Uint8Array>({
      start: async (controller) => {
        controller.enqueue(new Uint8Array(await this.arrayBuffer()));
        controller.close();
      },
    });
  };
}

beforeEach(async () => {
  http = mockFetch();
  http.on('GET', '/_/api/admin/session/s3-credentials', json({
    endpoint: 'http://proxy.test', region: 'us-east-1', access_key_id: 'ak', secret_access_key: 'sk', bucket: 'releases',
  }));
  http.on('POST', /^\/releases\/big\.bin\?uploads/, new Response(
    '<InitiateMultipartUploadResult><Bucket>releases</Bucket><Key>big.bin</Key><UploadId>u1</UploadId></InitiateMultipartUploadResult>',
    { status: 200, headers: { 'content-type': 'application/xml' } },
  ));
  await initFromSession();
});
afterEach(() => vi.unstubAllGlobals());

/** Upload 11 MiB in 5 MiB parts and cancel once the first part is in flight; the abort gets `abort`. */
async function cancelWithAbortAnswer(abort: Response): Promise<UploadTelemetry[]> {
  const controller = new AbortController();
  // UploadPart stays open until the cancel: the upload is mid-flight.
  http.on('PUT', /^\/releases\/big\.bin\?/, (_req) => () => new Promise<Response>((resolve) => {
    controller.signal.addEventListener('abort', () => resolve(new Response('', { status: 200, headers: { etag: '"p"' } })), { once: true });
    queueMicrotask(() => controller.abort());
  }));
  http.on('DELETE', /^\/releases\/big\.bin\?/, abort);
  const seen: UploadTelemetry[] = [];
  const out = await uploadObject('big.bin', new Blob([new Uint8Array(11 * MIB)]), {
    bucket: 'releases', partSize: 5 * MIB, queueSize: 1, signal: controller.signal, onTelemetry: (t) => seen.push(t),
  });
  expect(out).toBeUndefined();
  return seen;
}

const aborts = () => http.calls.filter((c) => c.method === 'DELETE');

test('a refused abort leaves the parts on the server, and the cancel says so', async () => {
  const seen = await cancelWithAbortAnswer(new Response(
    '<Error><Code>AccessDenied</Code><Message>Access Denied</Message></Error>',
    { status: 403, headers: { 'content-type': 'application/xml' } },
  ));
  expect(aborts().some((c) => c.path.includes('uploadId=u1'))).toBe(true);
  const last = seen[seen.length - 1];
  expect(last.status).toBe('cancelled');
  expect(last.partsKept).toBe(true);
});

test('an abort that removes the upload leaves nothing', async () => {
  const seen = await cancelWithAbortAnswer(new Response(null, { status: 204 }));
  expect(aborts().some((c) => c.path.includes('uploadId=u1'))).toBe(true);
  const last = seen[seen.length - 1];
  expect(last.status).toBe('cancelled');
  expect(last.partsKept).toBeUndefined();
});

test('an upload that another abort already removed (NoSuchUpload) leaves nothing', async () => {
  const seen = await cancelWithAbortAnswer(new Response(
    '<Error><Code>NoSuchUpload</Code><Message>gone</Message></Error>',
    { status: 404, headers: { 'content-type': 'application/xml' } },
  ));
  expect(seen[seen.length - 1].partsKept).toBeUndefined();
});
