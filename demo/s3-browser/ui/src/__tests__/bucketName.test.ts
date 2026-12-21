// Browser-review item 24: the bucket-name inputs silently rewrote what the
// user typed ("My_Bucket" became "mybucket"). They now keep the text and
// say what is wrong, with the server's rules (src/security.rs).
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { test } from 'vitest';
import { bucketNameError, exampleBucketName } from '../bucketName';

test('valid names pass', () => {
  for (const n of ['releases', 'db-archive', 'a.b-c', 'x12']) assert.equal(bucketNameError(n), null, n);
});

test('each rule names itself', () => {
  assert.match(bucketNameError('My_Bucket')!, /lowercase letters, digits, dots and hyphens/);
  assert.match(bucketNameError('ab')!, /3 to 63 characters/);
  assert.match(bucketNameError('a'.repeat(64))!, /3 to 63 characters/);
  assert.match(bucketNameError('a..b')!, /two dots in a row/);
  assert.match(bucketNameError('-abc')!, /start and end with a letter or digit/);
  assert.match(bucketNameError('abc.')!, /start and end with a letter or digit/);
  assert.match(bucketNameError('192.168.1.1')!, /IP address/);
  assert.match(bucketNameError('a.-b')!, /dot next to a hyphen/);
  assert.match(bucketNameError('xn--abc')!, /start with "xn--"/);
  assert.match(bucketNameError('sthree-x')!, /start with "sthree-"/);
  assert.match(bucketNameError('x-s3alias')!, /end with "-s3alias"/);
  assert.match(bucketNameError('x--ol-s3')!, /end with "--ol-s3"/);
  assert.match(bucketNameError('0x7f.0.0.1')!, /IP address/);
  assert.match(bucketNameError('127.1')!, /IP address/);
  assert.equal(bucketNameError(''), null); // empty: no message, the button is off
});

test('the example name is valid and never the name of a bucket that exists (UX r7 #17)', () => {
  assert.equal(bucketNameError(exampleBucketName()), null);
  assert.equal(exampleBucketName(['releases', 'db-archive']), 'my-bucket');
  assert.equal(exampleBucketName(['my-bucket']), 'my-bucket-2');
  assert.equal(exampleBucketName(['my-bucket', 'my-bucket-2']), 'my-bucket-3');
});

// The Rust side reads the same file (src/security.rs, validate_bucket_name_matches_the_shared_name_list).
test('the shared name list: same verdict as the proxy for every name (UX r9 #7)', () => {
  const list = JSON.parse(
    readFileSync(new URL('../../../../../tests/fixtures/bucket_names.json', import.meta.url), 'utf8'),
  ) as { valid: string[]; invalid: string[]; reasons: Record<string, string> };
  for (const n of list.valid) assert.equal(bucketNameError(n), null, `${n} must be valid`);
  for (const n of list.invalid.filter((x) => x !== '')) assert.notEqual(bucketNameError(n), null, `${n} must be refused`);
});

// R10-7: the proxy answers CreateBucket with the same sentence (src/security.rs, bucket_name_errors_use_the_shared_sentences).
test('the sentence of each refused name is the proxy sentence', () => {
  const list = JSON.parse(
    readFileSync(new URL('../../../../../tests/fixtures/bucket_names.json', import.meta.url), 'utf8'),
  ) as { invalid: string[]; reasons: Record<string, string> };
  for (const n of list.invalid.filter((x) => x !== '')) assert.equal(bucketNameError(n), list.reasons[n], n);
});
