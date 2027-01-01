import { expect, test } from 'vitest';
import { needsSignIn } from '../sessionGate';

test('a session that the server calls not valid asks for a sign-in, also when its S3 keys came back', () => {
  expect(needsSignIn(true, { valid: false })).toBe(true);
  expect(needsSignIn(false, { valid: false })).toBe(true);
});

test('a valid session stays in; a failed check trusts the restored keys', () => {
  expect(needsSignIn(true, { valid: true })).toBe(false);
  expect(needsSignIn(false, { valid: true })).toBe(false);
  expect(needsSignIn(true, null)).toBe(false);
  expect(needsSignIn(false, null)).toBe(true);
});
