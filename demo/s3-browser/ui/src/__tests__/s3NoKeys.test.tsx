import { beforeEach, describe, expect, test } from 'vitest';
import { NO_S3_KEYS_TEXT } from '../errorHandling';
import { json, mockFetch } from '../test/fetchMock';
import { disconnect, getPresignedUrl, headObject, listBuckets, listObjects } from '../s3client';

/** Any S3 request without keys is refused here, with no request: the server could only answer 403 and the browser logs it. */
describe('a session with no S3 keys', () => {
  let http: ReturnType<typeof mockFetch>;
  beforeEach(() => {
    http = mockFetch();
    http.on('GET', '/_/api/admin/buckets', json({ buckets: [] }));
    disconnect();
  });

  test('every S3 call fails as a 403 and sends no S3 request', async () => {
    const calls = [
      () => listBuckets(),
      () => listObjects('b', ''),
      () => headObject('k', 'b'),
      () => getPresignedUrl('k', 'b'),
    ];
    for (const call of calls) await expect(call()).rejects.toMatchObject({ status: 403, code: 'NoS3Keys', message: NO_S3_KEYS_TEXT });
    expect(http.calls.filter((c) => !c.path.startsWith('/_/'))).toEqual([]);
  });
});
