// A Retry or an Undo sends the held row of its first press; a row held again after a write of the page ended is refused before it is sent.
import { QueryClient } from '@tanstack/react-query';
import { beforeEach, expect, test } from 'vitest';
import type { IamPermission, IamUser } from '../adminApi';
import { qk } from '../queries/keys';
import { holdRow, permissionsRead, permissionsTarget, saveUser, switchRow, switchUsers } from '../queries/rowWrites';
import { json, mockFetch } from '../test/fetchMock';

const USERS = '/_/api/admin/users';
const R1: IamPermission = { id: 1, effect: 'Allow', actions: ['read'], resources: ['*'] };
const R2: IamPermission = { id: 2, effect: 'Allow', actions: ['read', 'write'], resources: ['*'] };
const version = (u: IamUser) => `uh:${u.enabled}:${JSON.stringify(u.permissions.map((p) => p.actions))}`;
let user: IamUser;
let http: ReturnType<typeof mockFetch>;
let failNext = false;
const stored = (next: Partial<IamUser>) => {
  user = { ...user, ...next };
  user.version = version(user);
};
beforeEach(() => {
  http = mockFetch();
  failNext = false;
  user = { id: 4, name: 'dana', access_key_id: 'AK4', enabled: true, created_at: '', permissions: [R1], group_ids: [], version: '' } as IamUser;
  user.version = version(user);
  http.on('PUT', `${USERS}/4`, (req) => {
    if (failNext) {
      failNext = false;
      return json({ error: 'bad_gateway', message: 'upstream' }, 503);
    }
    if (req.headers['if-match'] !== `"${user.version}"`) return json({ error: 'stale_version', message: 'stale' }, 409);
    stored(req.body as Partial<IamUser>);
    return json(user);
  });
  http.on('PATCH', USERS, (req) => {
    const b = req.body as { users: Array<{ id: number; version: string }>; enabled: boolean };
    if (b.users.some((r) => r.version !== user.version)) return json({ error: 'stale_version', message: 'stale' }, 409);
    stored({ enabled: b.enabled });
    return json({ changed: [4], users: [{ id: 4, version: user.version }] });
  });
  http.on('GET', USERS, () => json([user]));
});
const seeded = () => {
  const qc = new QueryClient();
  qc.setQueryData(qk.users.list(), [user]);
  return qc;
};
const cached = (qc: QueryClient) => qc.getQueryData<IamUser[]>(qk.users.list())![0];
const click = () => new Promise((r) => setTimeout(r, 0));
const outcome = (write: Promise<unknown>) => write.then(
  () => 'saved',
  (e: Error) => e.message,
);
const ifMatches = () => http.callsTo('PUT', `${USERS}/4`).map((c) => c.headers['if-match']);

test('P12: a Disable fails, the page changes the rules, another admin reverts them; a Retry that holds the old row again is refused before it is sent', async () => {
  const qc = seeded();
  const u = cached(qc);
  failNext = true;
  await outcome(switchRow(qc, 'user', holdRow(qc, 'user', u), { enabled: false }));
  await saveUser(qc, holdRow(qc, 'user', cached(qc)), { permissions: [R2] });
  stored({ permissions: [R1] });
  expect(user.version).toBe(u.version);
  await click();
  expect(await outcome(switchRow(qc, 'user', holdRow(qc, 'user', u), { enabled: false }))).not.toBe('saved');
  expect(user).toMatchObject({ enabled: true, permissions: [R1] });
  expect(ifMatches()).toHaveLength(2);
});

test('P13: a rule removal fails, the page disables the user, another admin enables her; a Retry that holds the old row again is refused before it is sent', async () => {
  stored({ permissions: [R1, R2] });
  const qc = seeded();
  const u = cached(qc);
  failNext = true;
  await outcome(saveUser(qc, holdRow(qc, 'user', u), { permissions: [R1] }));
  await switchRow(qc, 'user', holdRow(qc, 'user', cached(qc)), { enabled: false });
  stored({ enabled: true });
  expect(user.version).toBe(u.version);
  await click();
  expect(await outcome(saveUser(qc, holdRow(qc, 'user', u), { permissions: [R1] }))).not.toBe('saved');
  expect(user).toMatchObject({ enabled: true, permissions: [R1, R2] });
  expect(ifMatches()).toHaveLength(2);
});

test('P12b: the Retry sends the held row of the first press: it follows the page write, and the refusal names the revert of another admin', async () => {
  const qc = seeded();
  const held = holdRow(qc, 'user', cached(qc));
  failNext = true;
  await outcome(switchRow(qc, 'user', held, { enabled: false }));
  await saveUser(qc, holdRow(qc, 'user', cached(qc)), { permissions: [R2] });
  stored({ permissions: [R1] });
  await click();
  expect(await outcome(switchRow(qc, 'user', held, { enabled: false }))).toMatch(/Another admin changed the user dana \(permissions\)/);
  expect(user).toMatchObject({ enabled: true, permissions: [R1] });
});

test('P12c: with no other admin, the Retry with the held row of the first press follows the page write and saves', async () => {
  const qc = seeded();
  const held = holdRow(qc, 'user', cached(qc));
  failNext = true;
  await outcome(switchRow(qc, 'user', held, { enabled: false }));
  await saveUser(qc, holdRow(qc, 'user', cached(qc)), { permissions: [R2] });
  await click();
  expect(await outcome(switchRow(qc, 'user', held, { enabled: false }))).toBe('saved');
  expect(user).toMatchObject({ enabled: false, permissions: [R2] });
});

test('the Undo of a bulk Disable sends the answered row held at that write: it follows a later write of the page and saves', async () => {
  const qc = seeded();
  const { held } = await switchUsers(qc, [holdRow(qc, 'user', cached(qc))], false);
  await saveUser(qc, holdRow(qc, 'user', cached(qc)), { permissions: [R2] });
  await click();
  expect(await outcome(switchRow(qc, 'user', held[0], { enabled: true }))).toBe('saved');
  expect(user).toMatchObject({ enabled: true, permissions: [R2] });
});

test('a rule dialog opened on an older row than the page caches: its save is refused before it is sent, and the dialog reads the row again', async () => {
  const qc = seeded();
  const old = cached(qc);
  await switchRow(qc, 'user', holdRow(qc, 'user', old), { enabled: false });
  const read = permissionsRead(qc, 'user', old);
  await expect(permissionsTarget(qc, 'user', 4).put([{ id: 0, effect: 'Allow', actions: ['read', 'write'], resources: ['*'] }], read.version, read.value)).rejects.toThrow('The row changed after the dialog read it');
  expect(ifMatches()).toHaveLength(1);
});
