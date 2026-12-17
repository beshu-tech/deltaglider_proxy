// R2-01: only an answer that says so makes a bucket "missing"; a 503 or no answer is a backend that is down.
import { expect, test } from 'vitest';
import { classifyBucketProbe, defaultBucket, forgetsRememberedBucket } from '../bucketAvailability';
import { ApiError } from '../errorHandling';

test.each([
  [404, 'missing'],
  [403, 'missing'],
  [503, 'unavailable'],
  [500, 'unavailable'],
  [0, 'unavailable'],
])('a probe that fails with %s is %s', (status, expected) => {
  expect(classifyBucketProbe(new ApiError('x', status))).toBe(expected);
});

test('an SDK error is read by its HTTP status', () => {
  expect(classifyBucketProbe({ $metadata: { httpStatusCode: 503 } })).toBe('unavailable');
  expect(classifyBucketProbe({ $metadata: { httpStatusCode: 404 } })).toBe('missing');
  expect(classifyBucketProbe(new TypeError('Failed to fetch'))).toBe('unavailable');
});

test('R3-12: a remembered bucket that the list lacks is forgotten at a bare URL, never at a linked one', () => {
  expect(forgetsRememberedBucket('', ['a', 'b'], 'nope-bucket')).toBe(true);
  expect(forgetsRememberedBucket('', ['a', 'b'], 'a')).toBe(false);
  expect(forgetsRememberedBucket('nope-bucket', ['a', 'b'], 'nope-bucket')).toBe(false);
  expect(forgetsRememberedBucket('', [], 'nope-bucket')).toBe(false);
  expect(forgetsRememberedBucket('', ['a'], '')).toBe(false);
});

test('R3-12: a bare URL opens the last bucket when it is listed and answers, else the first that answers', () => {
  const list = [{ name: 'a', unavailable: true }, { name: 'b' }, { name: 'c' }];
  expect(defaultBucket(list, 'c')?.name).toBe('c');
  expect(defaultBucket(list, 'a')?.name).toBe('b');
  expect(defaultBucket(list, 'nope-bucket')?.name).toBe('b');
  expect(defaultBucket([{ name: 'a', unavailable: true }], 'x')?.name).toBe('a');
  expect(defaultBucket([], 'x')).toBeUndefined();
});
