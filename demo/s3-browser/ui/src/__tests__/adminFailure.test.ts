/** R17 class: an admin failure whose cause is the target or the account gets one plain sentence (the shared mapping). */
import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { afterEach, describe, expect, test } from 'vitest';
import { noteAccount } from '../accountStatus';
import { ADMIN_ENTITY_NOUN, ADMIN_FAILURE, type AdminEntity, adminFailureKind, goneText } from '../adminFailure';
import { ApiError, isSessionExpired, throwApiError } from '../errorHandling';
import { fieldSentence } from '../next/usersView';
import { bulkFailureSentence } from '../failureReason';
import { failureSentence, failureText } from '../next/errorText';
import { resultTitle } from '../next/delayedDelete';
import { plainError } from '../plainError';

afterEach(() => noteAccount({ user: null }));

describe('the kind of an admin failure', () => {
  test('401 ended, 403 admin codes not-admin, a 404 that names its entity gone, any other 404 none', () => {
    expect(adminFailureKind({ status: 401 })).toBe('ended');
    expect(adminFailureKind({ status: 403, code: 'admin_session_required' })).toBe('not-admin');
    expect(adminFailureKind({ status: 403, code: 'not_admin' })).toBe('not-admin');
    expect(adminFailureKind({ status: 403, code: 'forbidden' })).toBeNull();
    expect(adminFailureKind({ status: 404, code: 'not_found', entity: 'user' })).toBe('gone');
    expect(adminFailureKind({ status: 404, code: 'NoSuchBucket' })).toBe('gone');
    expect(adminFailureKind({ status: 404, code: 'not_found' })).toBeNull();
    expect(adminFailureKind({ status: 404 })).toBeNull();
    expect(adminFailureKind({ status: 404, code: 'NoSuchKey' })).toBeNull();
  });

  test('both 403 codes and the 401 still end the admin session for the pages', () => {
    for (const e of [new ApiError('x', 401), new ApiError('x', 403, 'admin_session_required'), new ApiError('x', 403, 'not_admin')]) expect(isSessionExpired(e)).toBe(true);
    expect(isSessionExpired(new ApiError('x', 404, 'not_found', 'This user no longer exists.', undefined, 'user'))).toBe(false);
  });

  test('an admin at an address the rule does not allow gets its own sentence, stays on the page and is not asked to sign in', () => {
    const e = new ApiError('x', 403, 'admin_address_not_allowed');
    expect(adminFailureKind(e)).toBe('other-address');
    expect(ADMIN_FAILURE['other-address']).toEqual({ text: 'Your account can use the admin pages only from other network addresses.', action: 'stay' });
    expect(isSessionExpired(e)).toBe(false);
    expect(plainError(e, 'The proxy could not save.').text).toBe('Your account can use the admin pages only from other network addresses.');
    expect(failureText(e, 'The proxy could not save.')).toBe('Your account can use the admin pages only from other network addresses.');
  });

  test('every kind has one sentence and one action', () => {
    expect(goneText('user')).toBe('This user no longer exists.');
    expect(ADMIN_FAILURE['not-admin']).toEqual({ text: 'You are no longer an administrator.', action: 'leave-admin' });
    expect(ADMIN_FAILURE.gone.action).toBe('refresh-list');
    expect(ADMIN_FAILURE.ended.action).toBe('sign-in');
  });
});

describe('plainError and failureText use the mapping', () => {
  test('a 404 that names its entity is a gone item, never the server text', () => {
    const user = new ApiError('Save user failed (404): x', 404, 'not_found', 'Not found.', undefined, 'user');
    expect(plainError(user, 'The proxy could not save the user.').text).toBe('This user no longer exists.');
    expect(failureText(user, 'The proxy did not change the user')).toBe('This user no longer exists.');
  });

  test('a demoted administrator reads the role, not a session text', () => {
    const e = new ApiError('x', 403, 'admin_session_required', 'this session can use only the object browser');
    expect(plainError(e, 'f').text).toBe('You are no longer an administrator.');
  });

  test('a wrong-key answer of a disabled account says that the account is disabled', () => {
    const wrong = new ApiError('x', 403, 'SignatureDoesNotMatch', 'The request signature we calculated does not match');
    expect(plainError(wrong, 'f').text).toBe('The access key or the secret key is wrong. Sign in again with valid credentials.');
    noteAccount({ user: { enabled: false } });
    expect(plainError(wrong, 'f').text).toBe('Your account is disabled. Ask an administrator to enable it.');
    noteAccount({ user: { enabled: true } });
    expect(plainError(wrong, 'f').text).toBe('The access key or the secret key is wrong. Sign in again with valid credentials.');
  });

  test('the server text of an invalid bucket name is its reason, without the prefixes', () => {
    const e = new ApiError('x', 400, 'invalid_bucket', 'Bucket: invalid bucket name: A bucket name has 3 to 63 characters (this one has 2).');
    expect(plainError(e, 'f').text).toBe('A bucket name has 3 to 63 characters (this one has 2).');
  });
});

describe('the reason of a failed bulk delete', () => {
  test('a denied object says it is the permission', () => {
    expect(bulkFailureSentence([{ error: 'AccessDenied: dana may not delete releases/a.bin' }])).toBe('You do not have permission to do this. Ask an administrator for access.');
    expect(bulkFailureSentence([])).toBeNull();
    expect(bulkFailureSentence(undefined)).toBeNull();
  });

  test('a key that a request rule refuses says so, not that the user lacks a permission', () => {
    expect(bulkFailureSentence([{ error: 'a request rule refuses to delete it' }])).toBe('A request rule refuses to delete it.');
    expect(bulkFailureSentence([{ error: 'a request rule refuses to read it: back soon' }])).toBe('A request rule refuses to read it: back soon.');
  });

  test('the result toast carries the reason after the count', () => {
    const job = { objects_done: 0, objects_failed: 1, objects_skipped_changed: 0, reason: 'You do not have permission to do this. Ask an administrator for access.' };
    expect(resultTitle(job, 1)).toBe('1 object could not be deleted. You do not have permission to do this. Ask an administrator for access.');
    expect(resultTitle({ ...job, reason: null }, 1)).toBe('1 object could not be deleted');
  });
});

describe('R19: a missing admin item is named by the entity of the 404 body', () => {
  const ENTITIES = Object.entries(ADMIN_ENTITY_NOUN) as Array<[AdminEntity, string]>;

  test.each(ENTITIES)('%s reads "This %s no longer exists." and keeps its final period on a page', (entity, noun) => {
    expect(goneText(entity)).toBe(`This ${noun} no longer exists.`);
    const err = new ApiError('x', 404, 'not_found', 'Not found: x.', undefined, entity);
    expect(failureSentence(err, 'The proxy did not save it.')).toBe(`This ${noun} no longer exists.`);
  });

  test('with no entity the sentence says "item"', () => {
    expect(goneText()).toBe('This item no longer exists.');
  });

  test('a real 404 body of each entity reads with its own noun through the one choke point (throwApiError)', async () => {
    for (const [entity, noun] of ENTITIES) {
      const body = { error: 'not_found', message: `This ${noun} no longer exists.`, entity };
      const res = new Response(JSON.stringify(body), { status: 404, headers: { 'content-type': 'application/json' } });
      const err = await throwApiError(res, 'Save').catch((e: unknown) => e);
      expect(err).toBeInstanceOf(ApiError);
      expect((err as ApiError).entity).toBe(entity);
      expect(plainError(err, 'The proxy did not save it.').text).toBe(`This ${noun} no longer exists.`);
    }
  });

  test('an S3 NoSuchBucket (a bucket removed by another client) is a gone bucket, without the backend text or the request id', () => {
    const sdk = Object.assign(new Error('The specified bucket does not exist.'), { name: 'NoSuchBucket', Code: 'NoSuchBucket', $metadata: { httpStatusCode: 404, requestId: 'ABC123' } });
    expect(plainError(sdk, 'The proxy did not delete the bucket.').text).toBe('This bucket no longer exists.');
    const wire = new ApiError('Delete bucket b failed (404) [NoSuchBucket]: The specified bucket does not exist. (request-id: ABC123)', 404, 'NoSuchBucket', 'The specified bucket does not exist.');
    expect(plainError(wire, 'f').text).toBe('This bucket no longer exists.');
  });

  test('the table matches the server table (src/admin_entity.rs): same wire names and nouns', () => {
    const rust = readFileSync(join(__dirname, '..', '..', '..', '..', '..', 'src', 'admin_entity.rs'), 'utf8');
    const slugs = [...rust.matchAll(/Self::(\w+) => "([\w ]+)",\n/g)].map((m) => [m[1], m[2]]);
    const half = slugs.length / 2;
    const bySlug = slugs.slice(0, half).map(([variant, slug], i) => [slug, slugs[half + i][1], variant === slugs[half + i][0]] as const);
    expect(bySlug.every(([, , same]) => same)).toBe(true);
    expect(Object.fromEntries(bySlug.map(([slug, noun]) => [slug, noun]))).toEqual({ ...ADMIN_ENTITY_NOUN });
  });

  test('a failure line keeps the final period of a whole admin sentence and of several sentences, and drops it for one other sentence', () => {
    const wrap = (detail: string, status = 400, entity?: AdminEntity) => failureSentence(new ApiError('x', status, 'bad', detail, undefined, entity), 'The proxy did not save it.');
    expect(failureSentence(new ApiError('x', 404, 'not_found', 'Not found.', undefined, 'group'), 'f')).toBe('This group no longer exists.');
    expect(failureSentence(new ApiError('x', 403, 'admin_address_not_allowed', 'x'), 'f')).toBe(ADMIN_FAILURE['other-address'].text);
    expect(wrap('the user changed after you loaded it, so nothing was saved. Reload it and make your change again')).toBe(
      'The user changed after you loaded it, so nothing was saved. Reload it and make your change again.',
    );
    expect(wrap('a user or group that the request names does not exist')).toBe('A user or group that the request names does not exist');
    expect(fieldSentence('Enter a name.')).toBe('Enter a name');
  });
});
