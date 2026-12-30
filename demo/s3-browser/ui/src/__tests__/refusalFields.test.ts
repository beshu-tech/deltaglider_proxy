// A refusal line names only the fields that move the row version: the table is the proxy's NOT_VERSIONED, kept in step by the second test.
import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { QueryClient } from '@tanstack/react-query';
import { beforeEach, expect, test } from 'vitest';
import type { IamGroup, IamUser } from '../adminApi';
import { staleChange, UNVERSIONED_FIELDS } from '../queries/rowWrites';
import { json, mockFetch } from '../test/fetchMock';

const user = (over: Partial<IamUser>): IamUser => ({ id: 4, name: 'dana', access_key_id: 'AKDANA', enabled: true, created_at: '', permissions: [], group_ids: [], version: 'u1', ...over }) as IamUser;
let http: ReturnType<typeof mockFetch>;
beforeEach(() => {
  http = mockFetch();
});

test('the line of a refused user write does not name Groups: a user version does not cover them', async () => {
  http.on('GET', '/_/api/admin/users', json([user({ group_ids: [1], permissions: [{ id: 1, effect: 'Allow', actions: ['read'], resources: ['*'] }], version: 'u2' })]));
  const text = await staleChange(new QueryClient(), 'user', user({}));
  expect(text).toBe('the user dana (permissions)');
});

test('the line of a refused group write names Members: a group version covers them', async () => {
  const group = { id: 1, name: 'dev', description: '', permissions: [], member_ids: [], created_at: '', version: 'g1' } as IamGroup;
  http.on('GET', '/_/api/admin/groups', json([{ ...group, member_ids: [4], version: 'g2' }]));
  http.on('GET', '/_/api/admin/users', json([user({})]));
  expect(await staleChange(new QueryClient(), 'group', group)).toBe('the group dev (members: dana joined)');
});

test('the table of unversioned fields is the NOT_VERSIONED of the proxy rows', () => {
  const rust = readFileSync(join(import.meta.dirname, '../../../../../src/api/admin/row_version.rs'), 'utf8');
  const found = [...rust.matchAll(/impl VersionedRow for (\w+) \{\s*const KIND: &'static str = "([^"]+)";\s*const NOT_VERSIONED: &'static \[&'static str\] = &\[([^\]]*)\];/g)].map((m) => [m[2], [...m[3].matchAll(/"([^"]+)"/g)].map((f) => f[1])] as const);
  // `updated_at` is in META for every row, so the table does not repeat it.
  const own = found.map(([kind, fields]) => [kind, fields.filter((f) => f !== 'updated_at')] as const);
  const wanted = Object.fromEntries(own.filter(([, fields]) => fields.length > 0).map(([kind, fields]) => [kind === 'mapping rule' ? 'rule' : kind, fields]));
  // An external identity is no page row of this table.
  delete wanted['external identity'];
  expect(UNVERSIONED_FIELDS).toEqual(wanted);
});
