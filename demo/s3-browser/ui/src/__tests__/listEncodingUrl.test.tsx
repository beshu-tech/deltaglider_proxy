/** r23 leftover: every UI list request sends encoding-type=url and decodes keys, prefixes and delimiters; one test per list function. */
import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import { json, mockFetch } from '../test/fetchMock';
import { countBucketObjects, decodeListText, firstKeyFrom, initFromSession, listCommonPrefixes, listDirectKeys, listObjects } from '../s3client';

// The key `dir/a<U+0001> b+c%d.txt` and the folder `dir/f<U+0001>/`, as the server sends them.
const KEY = 'dir/a\u0001 b+c%d.txt';
const FOLDER = 'dir/f\u0001/';
const KEY_WIRE = 'dir/a%01%20b%2Bc%25d.txt';
const FOLDER_WIRE = 'dir/f%01/';

const page = (extra = '') =>
  '<?xml version="1.0" encoding="UTF-8"?><ListBucketResult xmlns="http://s3.amazonaws.com/doc/2006-03-01/"><Name>releases</Name><Prefix>dir/</Prefix>'
  + `<Delimiter>/</Delimiter><EncodingType>url</EncodingType><KeyCount>2</KeyCount><MaxKeys>1000</MaxKeys><IsTruncated>false</IsTruncated>${extra}`
  + `<Contents><Key>${KEY_WIRE}</Key><LastModified>2026-10-01T00:00:00.000Z</LastModified><ETag>"a"</ETag><Size>3</Size>`
  + '<UserMetadata><Items><Key>x-amz-meta-dg-note</Key><Value>reference</Value></Items></UserMetadata></Contents>'
  + `<CommonPrefixes><Prefix>${FOLDER_WIRE}</Prefix></CommonPrefixes></ListBucketResult>`;

let http: ReturnType<typeof mockFetch>;
beforeEach(async () => {
  http = mockFetch();
  http.on('GET', '/_/api/admin/session/s3-credentials', json({ endpoint: 'http://proxy.test', region: 'us-east-1', access_key_id: 'ak', secret_access_key: 'sk', bucket: 'releases' }));
  http.on('GET', /^\/releases\/?\?/, (req) => {
    // Like the proxy: a plain list of a folder with a control character is refused.
    if (!/encoding-type=url/.test(req.path)) return new Response('<Error><Code>InvalidArgument</Code><Message>Send encoding-type=url</Message></Error>', { status: 400, headers: { 'content-type': 'application/xml' } });
    return new Response(page(), { status: 200, headers: { 'content-type': 'application/xml' } });
  });
  await initFromSession();
});
afterEach(() => vi.unstubAllGlobals());

const listCalls = () => http.calls.filter((c) => c.method === 'GET' && c.path.startsWith('/releases'));

test('listObjects asks for url encoding and decodes keys, folders and facts', async () => {
  const out = await listObjects('releases', 'dir/');
  expect(out.objects.map((o) => o.key)).toEqual([KEY]);
  expect(out.objects[0].storageType).toBe('reference');
  expect(out.folders).toEqual([FOLDER]);
  expect(listCalls()[0].path).toContain('encoding-type=url');
});

test('listCommonPrefixes decodes the folders', async () => {
  expect(await listCommonPrefixes('releases', 'dir/')).toEqual([FOLDER]);
  expect(listCalls()[0].path).toContain('encoding-type=url');
});

test('firstKeyFrom decodes the key it finds', async () => {
  expect(await firstKeyFrom('releases', 'dir/')).toBe(KEY);
  expect(listCalls()[0].path).toContain('encoding-type=url');
});

test('listDirectKeys decodes keys and folders and gives the next start-after decoded', async () => {
  http.on('GET', /^\/releases\/?\?/, () => new Response(page('').replace('<IsTruncated>false', '<IsTruncated>true'), { status: 200, headers: { 'content-type': 'application/xml' } }));
  const out = await listDirectKeys('releases', 'dir/');
  expect(out.keys).toEqual([KEY]);
  expect(out.next_start_after).toBe(FOLDER);
  expect(listCalls()[0].path).toContain('encoding-type=url');
});

test('countBucketObjects sends the encoding too, so a bucket with such a key counts', async () => {
  expect((await countBucketObjects('releases', 10)).count).toBe(2);
  expect(listCalls()[0].path).toContain('encoding-type=url');
});

test('decodeListText: plus is a space, percent sequences decode, a broken one stays', () => {
  expect(decodeListText('a+b%2Bc%25')).toBe('a b+c%');
  expect(decodeListText('%C3%A9')).toBe('é');
  expect(decodeListText('%E0%A4%A')).toBe('%E0%A4%A');
});
