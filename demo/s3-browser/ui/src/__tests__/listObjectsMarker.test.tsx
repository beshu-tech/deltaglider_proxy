/** R9-2 / R9-14: the marker of the folder being listed is never a row, in either UI. The real s3client runs over mockFetch. */
import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import { json, mockFetch } from '../test/fetchMock';
import { initFromSession, listObjects } from '../s3client';

const xml = (prefix: string, keys: string[]) =>
  `<?xml version="1.0" encoding="UTF-8"?><ListBucketResult xmlns="http://s3.amazonaws.com/doc/2006-03-01/"><Name>releases</Name><Prefix>${prefix}</Prefix>`
  + `<KeyCount>${keys.length}</KeyCount><MaxKeys>1000</MaxKeys><Delimiter>/</Delimiter><IsTruncated>false</IsTruncated>`
  + keys.map((k) => `<Contents><Key>${k}</Key><LastModified>2026-10-01T00:00:00.000Z</LastModified><ETag>"a"</ETag><Size>0</Size></Contents>`).join('')
  + '</ListBucketResult>';

let listing = '';
beforeEach(async () => {
  const http = mockFetch();
  http.on('GET', '/_/api/admin/session/s3-credentials', json({ endpoint: 'http://proxy.test', region: 'us-east-1', access_key_id: 'ak', secret_access_key: 'sk', bucket: 'releases' }));
  http.on('GET', /^\/releases\/?\?/, () => new Response(listing, { status: 200, headers: { 'content-type': 'application/xml' } }));
  await initFromSession();
});
afterEach(() => vi.unstubAllGlobals());

test('the marker of the listed folder is not an object of the listing', async () => {
  listing = xml('uploads/r9-folder/', ['uploads/r9-folder/', 'uploads/r9-folder/a.txt', 'uploads/r9-folder/b.txt']);
  const { objects } = await listObjects('releases', 'uploads/r9-folder/');
  expect(objects.map((o) => o.key)).toEqual(['uploads/r9-folder/a.txt', 'uploads/r9-folder/b.txt']);
});

test('the listing says that the folder has its marker, so an empty one is "empty", not a typo', async () => {
  listing = xml('empty/', ['empty/']);
  expect((await listObjects('releases', 'empty/')).folderMarked).toBe(true);
  listing = xml('typo/', []);
  expect((await listObjects('releases', 'typo/')).folderMarked).toBe(false);
});

test('a folder that holds only its marker lists no object', async () => {
  listing = xml('empty/', ['empty/']);
  expect((await listObjects('releases', 'empty/')).objects).toEqual([]);
});

test('the files under the prefix stay', async () => {
  listing = xml('a/', ['a/', 'a/b']);
  expect((await listObjects('releases', 'a/')).objects.map((o) => o.key)).toEqual(['a/b']);
});
