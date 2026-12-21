// R10-6: an account that cannot see the remembered bucket forgets it before any listing (no 403 in the console).
import { beforeEach, expect, test } from 'vitest';
import { forgetUnseenRememberedBucket } from '../bucketAvailability';
import { getBucket, setBucket } from '../s3client';

const iam = (permissions: unknown[] | undefined, is_admin = false) =>
  ({ mode: 'iam', user: { name: 'x', access_key_id: 'K', is_admin, permissions } }) as never;
const allow = (resources: string[]) => [{ id: 1, effect: 'Allow', actions: ['read'], resources }];

beforeEach(() => setBucket('db-archive'));

test('a user with no rule on the remembered bucket forgets it at a bare URL', () => {
  forgetUnseenRememberedBucket(iam([]), '');
  expect(getBucket()).toBe('');
});

test('a bucket that the account reaches, an admin, unknown rules and a linked URL keep it', () => {
  for (const [identity, url] of [[iam(allow(['db-archive/*'])), ''], [iam([], true), ''], [iam(undefined), ''], [iam([]), 'releases']] as const) {
    setBucket('db-archive');
    forgetUnseenRememberedBucket(identity, url);
    expect(getBucket()).toBe('db-archive');
  }
});
