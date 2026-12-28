// R24-5: a tick row reads as plain sentences: no parenthesis inside a parenthesis, and none after another.
import { expect, test } from 'vitest';
import { storageChangeSentence, type StorageChange } from '../storageChange';

const row = (over: Partial<StorageChange>): StorageChange => ({ class: 'backend', subject: "backend 'spare'", token: 't', covers: ["bucket 'tmpsrc'"], before: 's3 http://127.0.0.1:51241', after: 'now points to another place (s3 http://127.0.0.1:51242)', confirmed: false, ...over });

const ROWS: Array<[string, StorageChange]> = [
  ['a backend that points elsewhere', row({})],
  ['a backend that is removed', row({ after: 'is removed' })],
  ['a backend that shadows others', row({ shadows: true, after: 'is added (s3 http://x)' })],
  ['a bucket that maps to another backend', row({ class: 'bucket', subject: "bucket 'b'", before: "unrouted, served by the backend that holds it (default 'minio')", after: "backend 'spare'" })],
  ['a bucket whose new place has a note', row({ class: 'bucket', subject: "bucket 'b'", before: "backend 'a' (s3)", after: "backend 'b' (fs)" })],
  ['the default backend', row({ class: 'default_route', subject: 'default', before: 'minio', after: 'spare' })],
];

test.each(ROWS)('%s: no nested or consecutive parentheses', (_name, change) => {
  const text = storageChangeSentence(change);
  expect(text).not.toMatch(/\([^)]*\(/);
  expect(text).not.toMatch(/\)\s*\(/);
});

test('the before text is its own short sentence', () => {
  expect(storageChangeSentence(row({}))).toContain(' Before: s3 http://127.0.0.1:51241. ');
});

test('a row with a public bucket says that requests with no key read the new place', () => {
  const text = storageChangeSentence(row({ class: 'bucket', subject: "bucket 'downloads'", public_buckets: ['downloads'] }));
  expect(text).toMatch(/Bucket 'downloads' has a public prefix, so requests with no key then read the objects at the new place\.$/);
  expect(storageChangeSentence(row({}))).not.toMatch(/no key/);
});
