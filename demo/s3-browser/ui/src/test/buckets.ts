import { holdCredentials } from '../s3client';
import { json, type mockFetch } from './fetchMock';

/** The session of a test holds S3 keys: the browser sends no S3 request without them. */
export function giveSessionKeys(): void {
  holdCredentials('test-key', 'test-secret');
}

/** Routes for the two requests of `listBuckets()`: the S3 ListBuckets and the admin origins (`flagged` = a closed backend). */
export function mockBucketList(http: ReturnType<typeof mockFetch>, names: string[] = [], flagged: string[] = []): void {
  // A flagged bucket is on a backend that the server closed: only the admin origins list it.
  const origins = [...names.map((name) => ({ name })), ...flagged.map((name) => ({ name, unavailable: 'endpoint unreachable' }))];
  http.on('GET', '/_/api/admin/buckets', json({ buckets: origins }));
  giveSessionKeys();
  const items = names.map((n) => `<Bucket><Name>${n}</Name><CreationDate>2026-01-01T00:00:00.000Z</CreationDate></Bucket>`).join('');
  http.on('GET', /^\/(\?|$)/, () =>
    new Response(`<ListAllMyBucketsResult><Buckets>${items}</Buckets></ListAllMyBucketsResult>`, {
      status: 200,
      headers: { 'content-type': 'application/xml' },
    }),
  );
}

/** The two requests a rule editor sends on its own: the filter preview and the prefix listing. */
export function mockRuleEditorRequests(http: ReturnType<typeof mockFetch>): void {
  http.on(
    'POST',
    '/_/api/admin/jobs/filter-preview',
    json({ sampled: 0, truncated: false, included: 0, excluded: 0, not_included: 0, internal: 0, globs: [], keys: [] }),
  );
  http.on('GET', /^\/[^/_][^/?]*\/\?/, () =>
    new Response('<ListBucketResult xmlns="http://s3.amazonaws.com/doc/2006-03-01/"><IsTruncated>false</IsTruncated></ListBucketResult>', {
      status: 200,
      headers: { 'content-type': 'application/xml' },
    }),
  );
}

/** The probe of a bucket that the list does not show: a status and the S3 error code the server answers with. */
export function mockBucketProbe(http: ReturnType<typeof mockFetch>, bucket: string, status: number, code: string): void {
  http.on('HEAD', `/${bucket}/`, () => new Response(null, { status, headers: { 'x-amz-error-code': code } }));
}
