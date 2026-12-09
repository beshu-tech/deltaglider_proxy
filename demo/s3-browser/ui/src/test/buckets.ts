import { json, type mockFetch } from './fetchMock';

/** Routes for the two requests of `listBuckets()`: the S3 ListBuckets and the admin origins. */
export function mockBucketList(http: ReturnType<typeof mockFetch>, names: string[] = []): void {
  http.on('GET', '/_/api/admin/buckets', json({ buckets: names.map((name) => ({ name })) }));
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
