// The failures that only a new sign-in cures: the screens offer Sign In for these, Retry for the rest.
import { expect, test } from 'vitest';
import { ApiError } from '../errorHandling';
import { needsSignIn, plainError } from '../plainError';

const sdk = (status: number, code: string) => Object.assign(new Error('x'), { name: code, $metadata: { httpStatusCode: status } });

test.each([
  [sdk(403, 'InvalidAccessKeyId'), true],
  [sdk(403, 'SignatureDoesNotMatch'), true],
  [new ApiError('List objects failed (403) [InvalidAccessKeyId]: The key is not known', 403, 'InvalidAccessKeyId'), true],
  [new ApiError('API /_/api/admin/users failed (401): unauthorized', 401), false],
  [sdk(403, 'AccessDenied'), false],
  [sdk(503, 'SlowDown'), false],
  [new TypeError('Failed to fetch'), false],
  [null, false],
])('needsSignIn(%o) is %s', (err, expected) => {
  expect(needsSignIn(err)).toBe(expected);
});

test('the sentence of a sign-in failure names the sign-in', () => {
  expect(plainError(sdk(403, 'InvalidAccessKeyId'), 'x').text).toMatch(/Sign in again/);
});
