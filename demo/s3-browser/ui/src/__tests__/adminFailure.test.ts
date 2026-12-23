/** R17 class: an admin failure whose cause is the target or the account gets one plain sentence (the shared mapping). */
import { afterEach, describe, expect, test } from 'vitest';
import { noteAccount } from '../accountStatus';
import { ADMIN_FAILURE, type AdminEntity, adminEntityOf, adminFailureKind, goneText } from '../adminFailure';
import { ApiError, isSessionExpired, throwApiError } from '../errorHandling';
import { fieldSentence } from '../next/usersView';
import { bulkFailureSentence } from '../failureReason';
import { failureSentence, failureText } from '../next/errorText';
import { resultTitle } from '../next/delayedDelete';
import { plainError } from '../plainError';

afterEach(() => noteAccount({ user: null }));

describe('the kind of an admin failure', () => {
  test('401 ended, 403 admin codes not-admin, a bare 404 gone, a 404 with its own sentence none', () => {
    expect(adminFailureKind({ status: 401 })).toBe('ended');
    expect(adminFailureKind({ status: 403, code: 'admin_session_required' })).toBe('not-admin');
    expect(adminFailureKind({ status: 403, code: 'not_admin' })).toBe('not-admin');
    expect(adminFailureKind({ status: 403, code: 'forbidden' })).toBeNull();
    expect(adminFailureKind({ status: 404, detail: 'not found' })).toBe('gone');
    expect(adminFailureKind({ status: 404, detail: 'Bucket nope does not exist.' })).toBeNull();
    expect(adminFailureKind({ status: 404, code: 'NoSuchKey' })).toBeNull();
  });

  test('both 403 codes and the 401 still end the admin session for the pages', () => {
    for (const e of [new ApiError('x', 401), new ApiError('x', 403, 'admin_session_required'), new ApiError('x', 403, 'not_admin')]) expect(isSessionExpired(e)).toBe(true);
    expect(isSessionExpired(new ApiError('x', 404, undefined, 'not found'))).toBe(false);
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
  test('a bare "not found" is a gone item, never "Not found."', () => {
    const e = new ApiError('Save user failed (404): not found', 404, undefined, 'not found');
    expect(plainError(e, 'The proxy could not save the user.').text).toBe('This item no longer exists.');
    const user = new ApiError('Save user failed (404): not found', 404, undefined, 'not found', undefined, 'user');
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

  test('the result toast carries the reason after the count', () => {
    const job = { objects_done: 0, objects_failed: 1, objects_skipped_changed: 0, reason: 'You do not have permission to do this. Ask an administrator for access.' };
    expect(resultTitle(job, 1)).toBe('1 object could not be deleted. You do not have permission to do this. Ask an administrator for access.');
    expect(resultTitle({ ...job, reason: null }, 1)).toBe('1 object could not be deleted');
  });
});

describe('R18-4: a missing admin entity is named by the path of the request', () => {
  const ENTITIES: Array<[string, string]> = [
    ['/_/api/admin/users/7', 'user'],
    ['/_/api/admin/groups/3', 'group'],
    ['/_/api/admin/backends/hetzner-fsn1', 'backend'],
    ['/_/api/admin/buckets/releases', 'bucket'],
    ['/_/api/admin/ext-auth/providers/okta', 'provider'],
    ['/_/api/admin/ext-auth/mappings/4', 'mapping rule'],
    ['/_/api/admin/sessions/abc', 'session'],
    ['/_/api/admin/objects/jobs/9', 'job'],
    ['/_/api/admin/jobs/12', 'job'],
    ['/_/api/admin/event-outbox/5', 'event'],
  ];

  test.each(ENTITIES)('%s is a %s', (path, entity) => {
    expect(adminEntityOf(`http://localhost:9000${path}?x=1`)).toBe(entity);
    expect(goneText(entity as AdminEntity)).toBe(`This ${entity} no longer exists.`);
  });

  test('a path of no entity, and a plain S3 URL, name nothing', () => {
    expect(adminEntityOf('http://localhost/_/api/admin/users')).toBeUndefined();
    expect(adminEntityOf('http://localhost/releases/a.bin')).toBeUndefined();
    expect(goneText()).toBe('This item no longer exists.');
  });

  test('a real 404 of each entity reads with its own noun through the one choke point (throwApiError)', async () => {
    for (const [path, entity] of ENTITIES) {
      const res = Object.defineProperty(new Response(JSON.stringify({ error: 'not found' }), { status: 404, headers: { 'content-type': 'application/json' } }), 'url', { value: `http://localhost${path}` });
      const err = await throwApiError(res, 'Save').catch((e: unknown) => e);
      expect(plainError(err, 'The proxy did not save it.').text).toBe(`This ${entity} no longer exists.`);
    }
  });

  test('a failure line keeps the final period of a whole admin sentence and of several sentences, and drops it for one other sentence', () => {
    const wrap = (detail: string, status = 400, entity?: AdminEntity) => failureSentence(new ApiError('x', status, 'bad', detail, undefined, entity), 'The proxy did not save it.');
    expect(failureSentence(new ApiError('x', 404, undefined, 'not found', undefined, 'group'), 'f')).toBe('This group no longer exists.');
    expect(failureSentence(new ApiError('x', 403, 'admin_address_not_allowed', 'x'), 'f')).toBe(ADMIN_FAILURE['other-address'].text);
    expect(wrap('the user changed after you loaded it, so nothing was saved. Reload it and make your change again')).toBe(
      'The user changed after you loaded it, so nothing was saved. Reload it and make your change again.',
    );
    expect(wrap('a user or group that the request names does not exist')).toBe('A user or group that the request names does not exist');
    expect(fieldSentence('Enter a name.')).toBe('Enter a name');
  });
});
