import assert from 'node:assert/strict';
import { test } from 'vitest';
import { canSeeBucket, canUse, knowsNoAccess } from '../permissions';
import type { WhoamiResponse } from '../adminApi/whoami';

const identity: WhoamiResponse = {
  mode: 'iam',
  version: 'test',
  user: {
    name: 'prefix-user',
    access_key_id: 'AKIATEST',
    is_admin: false,
    permissions: [
      {
        id: 1,
        effect: 'Allow',
        actions: ['read', 'write', 'delete'],
        resources: ['artifacts/team-a/*'],
      },
      {
        id: 2,
        effect: 'Allow',
        actions: ['list'],
        resources: ['artifacts', 'artifacts/*'],
        conditions: {
          StringLike: {
            's3:prefix': ['', 'team-a/', 'team-a/*'],
          },
        },
      },
      {
        id: 3,
        effect: 'Deny',
        actions: ['delete'],
        resources: ['artifacts/team-a/protected/*'],
      },
    ],
  },
};

test('canUse: allow/deny resolution for a prefix-scoped IAM user', () => {
  assert.equal(canUse(identity, 'read', 'artifacts', 'team-a/report.txt'), true);
  assert.equal(canUse(identity, 'write', 'artifacts', 'team-a/'), true);
  assert.equal(canUse(identity, 'write', 'artifacts', 'team-a/report.txt'), true);
  assert.equal(canUse(identity, 'delete', 'artifacts', 'team-a/report.txt'), true);
  assert.equal(canUse(identity, 'delete', 'artifacts', 'team-a/protected/report.txt'), false);

  assert.equal(canUse(identity, 'read', 'artifacts', 'team-b/report.txt'), false);
  assert.equal(canUse(identity, 'write', 'artifacts', 'team-b/'), false);
  assert.equal(canUse(identity, 'delete', 'artifacts', 'team-b/report.txt'), false);

  assert.equal(canUse(identity, 'list', 'artifacts', ''), true);
  assert.equal(canUse(identity, 'list', 'artifacts', 'team-a/'), true);
  assert.equal(canUse(identity, 'list', 'artifacts', 'team-a/reports/'), true);
  assert.equal(canUse(identity, 'list', 'artifacts', 'team-b/'), false);
});

test('canUse: StringEquals s3:prefix condition is an exact match, not a prefix', () => {
  const exactPrefixIdentity: WhoamiResponse = {
    ...identity,
    user: {
      ...identity.user!,
      permissions: [
        {
          id: 1,
          effect: 'Allow',
          actions: ['list'],
          resources: ['artifacts', 'artifacts/*'],
          conditions: {
            StringEquals: {
              's3:prefix': ['team-a/'],
            },
          },
        },
      ],
    },
  };

  assert.equal(canUse(exactPrefixIdentity, 'list', 'artifacts', 'team-a/'), true);
  assert.equal(canUse(exactPrefixIdentity, 'list', 'artifacts', 'team-a/reports/'), false);
});

test('canUse: open mode allows everything; no identity denies everything', () => {
  const openIdentity: WhoamiResponse = { mode: 'open', version: 'test', user: null };
  assert.equal(canUse(openIdentity, 'write', 'anything', 'anywhere'), true);
  assert.equal(canUse(null, 'read', 'artifacts', 'team-a/report.txt'), false);
});

// R1-15: a bucket the account cannot see answers 403 to the bucket status: do not ask.
test('canSeeBucket: an Allow rule on the bucket or on a prefix of it, an admin, or open access', () => {
  const user = (resources: string[], effect: 'Allow' | 'Deny' = 'Allow') =>
    ({ mode: 'iam', user: { name: 'x', access_key_id: 'K', is_admin: false, permissions: [{ id: 1, effect, actions: ['read'], resources }] } }) as never;
  assert.equal(canSeeBucket(user(['releases/*']), 'releases'), true);
  assert.equal(canSeeBucket(user(['releases/ci/*']), 'releases'), true);
  assert.equal(canSeeBucket(user(['rel*']), 'releases'), true);
  assert.equal(canSeeBucket(user(['*']), 'releases'), true);
  assert.equal(canSeeBucket(user(['other/*']), 'releases'), false);
  assert.equal(canSeeBucket(user(['releases/*'], 'Deny'), 'releases'), false);
  assert.equal(canSeeBucket(null, 'releases'), false);
  assert.equal(canSeeBucket({ mode: 'open', user: null }, 'releases'), true);
  assert.equal(canSeeBucket({ mode: 'bootstrap', user: { name: 'a', access_key_id: 'K', is_admin: true } } as never, 'releases'), true);
});

// R8-15: an account whose known rules reach no part of the bucket asks nothing; unknown rules ask.
test('knowsNoAccess: only an IAM user with known rules and no Allow rule that reaches the bucket', () => {
  const user = (permissions: unknown[] | undefined, is_admin = false) =>
    ({ mode: 'iam', user: { name: 'x', access_key_id: 'K', is_admin, permissions } }) as never;
  const allow = (resources: string[]) => [{ id: 1, effect: 'Allow', actions: ['read'], resources }];
  assert.equal(knowsNoAccess(user([]), 'releases'), true);
  assert.equal(knowsNoAccess(user(allow(['other/*'])), 'releases'), true);
  assert.equal(knowsNoAccess(user(allow(['releases/ci/*'])), 'releases'), false);
  assert.equal(knowsNoAccess(user(allow(['*'])), 'releases'), false);
  assert.equal(knowsNoAccess(user(undefined), 'releases'), false);
  assert.equal(knowsNoAccess(user([], true), 'releases'), false);
  assert.equal(knowsNoAccess({ mode: 'iam', user: null }, 'releases'), false);
  assert.equal(knowsNoAccess({ mode: 'bootstrap', user: null }, 'releases'), false);
  // Bootstrap and open modes never read a rule list, whatever the answer carries.
  assert.equal(knowsNoAccess({ mode: 'bootstrap', user: { name: 'admin', access_key_id: 'K', is_admin: false, permissions: [] } } as never, 'releases'), false);
  assert.equal(knowsNoAccess({ mode: 'open', user: { name: 'x', access_key_id: 'K', is_admin: false, permissions: [] } } as never, 'releases'), false);
  assert.equal(knowsNoAccess({ mode: 'open', user: null }, 'releases'), false);
  assert.equal(knowsNoAccess(null, 'releases'), false);
  assert.equal(knowsNoAccess(user([]), ''), false);
});

// R39-1: `read` implies listing (the server lists for it); a Deny of `read` hides no name; write does not list.
test('canUse: an Allow of read lets the account list, nothing else follows from it', () => {
  const who = (permissions: NonNullable<NonNullable<WhoamiResponse['user']>['permissions']>): WhoamiResponse => ({
    mode: 'iam',
    version: 'test',
    user: { name: 'rd-b', access_key_id: 'AKIATEST', is_admin: false, permissions },
  });
  const reader = who([{ id: 1, effect: 'Allow', actions: ['read'], resources: ['r39-b/*'] }]);
  assert.equal(canUse(reader, 'list', 'r39-b', ''), true);
  assert.equal(canUse(reader, 'list', 'r39-b', 'nothing-here/'), true);
  assert.equal(canUse(reader, 'list', 'other', ''), false);
  assert.equal(canUse(reader, 'write', 'r39-b', 'a/'), false);
  assert.equal(canUse(reader, 'delete', 'r39-b', 'a'), false);

  const denyRead = who([
    { id: 1, effect: 'Allow', actions: ['read'], resources: ['r39-b/*'] },
    { id: 2, effect: 'Deny', actions: ['read'], resources: ['r39-b/secret/*'] },
  ]);
  assert.equal(canUse(denyRead, 'list', 'r39-b', 'secret/'), true);
  assert.equal(canUse(denyRead, 'read', 'r39-b', 'secret/x'), false);

  const denyList = who([
    { id: 1, effect: 'Allow', actions: ['read'], resources: ['r39-b/*'] },
    { id: 2, effect: 'Deny', actions: ['list'], resources: ['r39-b/secret/*'] },
  ]);
  assert.equal(canUse(denyList, 'list', 'r39-b', 'secret/'), false);

  const writer = who([{ id: 1, effect: 'Allow', actions: ['write'], resources: ['r39-b/*'] }]);
  assert.equal(canUse(writer, 'list', 'r39-b', ''), false);
});
