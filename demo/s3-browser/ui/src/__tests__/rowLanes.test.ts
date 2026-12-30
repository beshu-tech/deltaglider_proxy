// The lane of a row only substitutes through the writes queued ahead of a write; versions are content hashes, so they repeat.
import { QueryClient } from '@tanstack/react-query';
import { beforeEach, expect, test } from 'vitest';
import type { IamGroup, IamUser } from '../adminApi';
import { qk } from '../queries/keys';
import { changeMembers, describeGroup, duplicateUser, holdRow, saveUser, switchRow, switchUsers } from '../queries/rowWrites';
import { json, mockFetch, type RecordedRequest } from '../test/fetchMock';

const GROUPS = '/_/api/admin/groups';
const USERS = '/_/api/admin/users';
const STALE = () => json({ error: 'stale_version', message: 'stale' }, 409);

type Group = IamGroup;
let group: Group;
const groupVersion = (g: { description: string; member_ids: number[] }) => `h:${g.description}:${g.member_ids.join(',')}`;
const putGroup = (req: RecordedRequest) => {
  if (req.headers['if-match'] !== `"${group.version}"`) return STALE();
  const b = req.body as { add_member_ids?: number[]; remove_member_ids?: number[]; description?: string };
  const m = new Set([...group.member_ids, ...(b.add_member_ids ?? [])]);
  (b.remove_member_ids ?? []).forEach((i) => m.delete(i));
  group = { ...group, ...(b.description !== undefined ? { description: b.description } : {}), member_ids: [...m].sort((a, b) => a - b) };
  group.version = groupVersion(group);
  return json(group);
};

let user: IamUser;
const userVersion = (u: { enabled: boolean }) => `uh:${u.enabled}`;

let http: ReturnType<typeof mockFetch>;
beforeEach(() => {
  http = mockFetch();
  group = { id: 1, name: 'eng', description: '', permissions: [], member_ids: [3], created_at: '', version: '' };
  group.version = groupVersion(group);
  user = { id: 4, name: 'dana', access_key_id: 'AK4', enabled: false, created_at: '', permissions: [], group_ids: [], version: '' } as IamUser;
  user.version = userVersion(user);
  http.on('PUT', `${GROUPS}/1`, putGroup);
  http.on('GET', GROUPS, () => json([group]));
  http.on('GET', USERS, () => json([user]));
});

const cachedGroup = (qc: QueryClient) => qc.getQueryData<Group[]>(qk.groups.list())![0];
const seeded = () => {
  const qc = new QueryClient();
  qc.setQueryData(qk.groups.list(), [group]);
  qc.setQueryData(qk.users.list(), [user]);
  return qc;
};
const threeSaves = async (qc: QueryClient) => {
  for (const text of ['a', 'ab', '']) await describeGroup(qc, holdRow(qc, 'group', cachedGroup(qc)), text);
};

test('a row that returns to an earlier content: a press on the row the page shows is no refusal', async () => {
  const qc = seeded();
  await threeSaves(qc);
  expect(cachedGroup(qc).version).toBe(group.version);
  await changeMembers(qc, 1, { remove: [3] });
  expect(group.member_ids).toEqual([]);
  expect(http.callsTo('PUT', `${GROUPS}/1`).map((c) => c.headers['if-match'])).toEqual(['"h::3"', '"h:a:3"', '"h:ab:3"', '"h::3"']);
});

test('a row that returns to an earlier content: another admin who lands on an older version of it is not overwritten', async () => {
  const qc = seeded();
  await threeSaves(qc);
  const shown = cachedGroup(qc);
  // Another admin writes "a": the content, so the version, of an earlier step of this page.
  group = { ...group, description: 'a' };
  group.version = groupVersion(group);
  await expect(describeGroup(qc, holdRow(qc, 'group', shown), 'mine')).rejects.toThrow(/Another admin changed the group eng/);
  expect(group.description).toBe('a');
});

/** A route that applies its write at once and holds its answer until `release` runs. */
function holdAnswer(method: string, path: string, apply: (req: RecordedRequest) => Response) {
  let release!: () => void;
  const gate = new Promise<void>((r) => (release = r));
  http.on(method, path, (req) => {
    const answer = apply(req);
    return () => gate.then(() => answer);
  });
  return release;
}

const putUser = (req: RecordedRequest) => {
  if (req.headers['if-match'] !== `"${user.version}"`) return STALE();
  user = { ...user, ...(req.body as { enabled: boolean }) };
  user.version = userVersion(user);
  return json(user);
};

test('a bulk Disable waits for the single Enable of the same user and sends the version that Enable answered', async () => {
  const qc = seeded();
  const shown = { ...user };
  http.on('PATCH', USERS, (req) => {
    const b = req.body as { users: Array<{ id: number; version: string }>; enabled: boolean };
    if (b.users.some((r) => r.version !== user.version)) return STALE();
    user = { ...user, enabled: b.enabled };
    user.version = userVersion(user);
    return json({ changed: b.users.map((r) => r.id), users: b.users.map((r) => ({ id: r.id, version: user.version })) });
  });
  const release = holdAnswer('PUT', `${USERS}/4`, putUser);
  const enabling = saveUser(qc, holdRow(qc, 'user', { id: 4, version: shown.version }), { enabled: true });
  await new Promise((r) => setTimeout(r, 20));
  // Held on the version that the page showed before the Enable.
  const disabling = switchUsers(qc, [holdRow(qc, 'user', shown)], false);
  release();
  await enabling;
  await expect(disabling).resolves.toMatchObject({ changed: [4] });
  expect(user.enabled).toBe(false);
  expect(http.callsTo('PATCH', USERS)[0].body).toEqual({ users: [{ id: 4, version: 'uh:true' }], enabled: false });
});

test('Duplicate User waits for the Enable of the source user and sends the version that Enable answered', async () => {
  const qc = seeded();
  const shown = { ...user };
  http.on('POST', `${USERS}/4/clone`, (req) => (req.headers['if-match'] === `"${user.version}"` ? json({ ...user, id: 9, name: 'dana-copy', version: 'u9' }, 201) : STALE()));
  const release = holdAnswer('PUT', `${USERS}/4`, putUser);
  const enabling = saveUser(qc, holdRow(qc, 'user', { id: 4, version: shown.version }), { enabled: true });
  await new Promise((r) => setTimeout(r, 20));
  const copying = duplicateUser(qc, holdRow(qc, 'user', shown), 'dana-copy');
  release();
  await enabling;
  await expect(copying).resolves.toMatchObject({ id: 9 });
  expect(http.callsTo('POST', `${USERS}/4/clone`)[0].headers['if-match']).toBe('"uh:true"');
});

test('a refusal after the page\'s own queued write names only the change of the other admin', async () => {
  const qc = seeded();
  let release!: () => void;
  const gate = new Promise<void>((r) => (release = r));
  let first = true;
  http.on('PUT', `${GROUPS}/1`, (req) => {
    if (!first) return putGroup(req);
    first = false;
    // The description is stored; then another admin widens the group before the next write of the page starts.
    const answer = putGroup(req);
    group = { ...group, permissions: [{ id: 9, effect: 'Allow', actions: ['*'], resources: ['*'] }] };
    group.version = `${groupVersion(group)}:wide`;
    return () => gate.then(() => answer);
  });
  const describing = describeGroup(qc, holdRow(qc, 'group', cachedGroup(qc)), 'Build team');
  const removing = changeMembers(qc, 1, { remove: [3] });
  release();
  await describing;
  await expect(removing).rejects.toThrow(/^Another admin changed the group eng \(permissions\) after this page showed it, so nothing was saved/);
});

test('a bulk Disable then a press refused by another admin: the line does not name the Disable', async () => {
  const ver = (u: IamUser) => `uh:${u.enabled}:${u.permissions.length}`;
  user = { ...user, enabled: true };
  user.version = ver(user);
  let release!: () => void;
  const gate = new Promise<void>((r) => (release = r));
  http.on('PATCH', USERS, (req) => () =>
    gate.then(() => {
      const b = req.body as { users: Array<{ version: string }>; enabled: boolean };
      if (b.users.some((r) => r.version !== user.version)) return STALE();
      user = { ...user, enabled: b.enabled };
      user.version = ver(user);
      const answer = json({ changed: [4], users: [{ id: 4, version: user.version }] });
      // Another admin widens dana right after the Disable.
      user = { ...user, permissions: [{ id: 1, effect: 'Allow', actions: ['*'], resources: ['*'] }] } as IamUser;
      user.version = ver(user);
      return answer;
    }),
  );
  http.on('PUT', `${USERS}/4`, (req) => (req.headers['if-match'] !== `"${user.version}"` ? STALE() : json(user)));
  const qc = seeded();
  const shown = { ...user };
  const disabling = switchUsers(qc, [holdRow(qc, 'user', shown)], false);
  let err: unknown;
  const pressing = switchRow(qc, 'user', holdRow(qc, 'user', shown), { enabled: true }).catch((e) => (err = e));
  release();
  await Promise.all([disabling, pressing]);
  expect(String((err as Error)?.message)).toMatch(/dana \(permissions\)/);
});

test('a save from a row read before a queued press follows that press, in flight and after it answered', async () => {
  http.on('PUT', `${USERS}/4`, putUser);
  const qc = seeded();
  const read = holdRow(qc, 'user', { ...user });
  const pressing = switchRow(qc, 'user', holdRow(qc, 'user', { ...user }), { enabled: true });
  const saving = saveUser(qc, read, { permissions: [] });
  await Promise.all([pressing, saving]);
  // The press has answered and the lane is empty: the same stale read still follows it.
  await saveUser(qc, read, { permissions: [] });
  expect(http.callsTo('PUT', `${USERS}/4`).map((c) => c.headers['if-match'])).toEqual(['"uh:false"', '"uh:true"', '"uh:true"']);
});
