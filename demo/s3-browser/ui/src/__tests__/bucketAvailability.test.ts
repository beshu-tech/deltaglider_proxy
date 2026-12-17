// R2-01: only an answer that says so makes a bucket "missing"; a 503 or no answer is a backend that is down.
import { expect, test } from 'vitest';
import { classifyBucketProbe } from '../bucketAvailability';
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
