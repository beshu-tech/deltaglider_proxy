// A write follows only the writes of its page that came after the read it holds; no read that started before a write lands after it.
import { QueryClient } from '@tanstack/react-query';
import { beforeEach, expect, test } from 'vitest';
import { getGroups, type IamGroup, type IamUser } from '../adminApi';
import { RowStale } from '../next/heldRow';
import { qk } from '../queries/keys';
import { changeMembers, describeGroup, holdRow, iamRowRead, iamRowTarget, permissionsRead, permissionsTarget, saveUser, staleChange, switchRow, switchUsers } from '../queries/rowWrites';
import { json, mockFetch, type RecordedRequest } from '../test/fetchMock';

const GROUPS = '/_/api/admin/groups';
const USERS = '/_/api/admin/users';
const STALE = () => json({ error: 'stale_version', message: 'stale' }, 409);

let group: IamGroup;
const version = (g: IamGroup) => `h:${g.name}:${g.description}:${g.member_ids.join(',')}:${g.permissions.length}`;
const stored = (next: Partial<IamGroup>) => {
  group = { ...group, ...next };
  group.version = version(group);
};
const putGroup = (req: RecordedRequest) => {
  if (req.headers['if-match'] !== `"${group.version}"`) return STALE();
  const { add_member_ids: add = [], remove_member_ids: remove = [], ...rest } = req.body as Partial<IamGroup> & { add_member_ids?: number[]; remove_member_ids?: number[] };
  const members = new Set([...group.member_ids, ...add]);
  remove.forEach((id) => members.delete(id));
  stored({ ...rest, member_ids: [...members].sort((a, b) => a - b) });
  return json(group);
};
/** The next group read answers the group as stored when it arrives, but only when `release` runs. */
const slowRead = (http: ReturnType<typeof mockFetch>) => {
  let release = () => {};
  let used = false;
  http.on('GET', GROUPS, () => {
    if (used) return json([group]);
    used = true;
    const snapshot = [group];
    return new Promise<Response>((resolve) => (release = () => resolve(json(snapshot))));
  });
  return () => release();
};

let http: ReturnType<typeof mockFetch>;
beforeEach(() => {
  http = mockFetch();
  group = { id: 1, name: 'eng', description: '', permissions: [], member_ids: [3], created_at: '', version: '' };
  group.version = version(group);
  http.on('PUT', `${GROUPS}/1`, putGroup);
  http.on('GET', GROUPS, () => json([group]));
  http.on('GET', USERS, () => json([{ id: 3, name: 'ci', access_key_id: 'AK3', enabled: true, created_at: '', permissions: [], group_ids: [1], version: 'u3' }]));
});
const seeded = () => {
  const qc = new QueryClient();
  qc.setQueryData(qk.groups.list(), [group]);
  return qc;
};
const cached = (qc: QueryClient) => qc.getQueryData<IamGroup[]>(qk.groups.list())![0];
const ifMatches = () => http.callsTo('PUT', `${GROUPS}/1`).map((c) => c.headers['if-match']);

test('another admin reverts the page write, the page reads it, the admin writes it again: a press on the read is refused and names it', async () => {
  const qc = seeded();
  await describeGroup(qc, holdRow(qc, 'group', cached(qc)), 'x');
  stored({ description: '' });
  qc.setQueryData(qk.groups.list(), [group]);
  stored({ description: 'x' });
  const press = changeMembers(qc, 1, { remove: [3] });
  await expect(press).rejects.toThrow(/Another admin changed the group eng \(description\)/);
  expect(group).toMatchObject({ description: 'x', member_ids: [3] });
  expect(ifMatches()).toEqual(['"h:eng::3:0"', '"h:eng::3:0"']);
});

test('a list read that started before a write of the page does not land after it: the next press is no refusal', async () => {
  const qc = seeded();
  const release = slowRead(http);
  const refetch = qc.fetchQuery({ queryKey: qk.groups.list(), queryFn: getGroups, staleTime: 0 }).catch(() => undefined);
  await describeGroup(qc, holdRow(qc, 'group', cached(qc)), 'x');
  release();
  await refetch;
  expect(cached(qc).description).toBe('x');
  await changeMembers(qc, 1, { remove: [3] });
  expect(group).toMatchObject({ description: 'x', member_ids: [] });
});

test('a refusal read that started before a write of the page does not land after it: the next press is no refusal', async () => {
  const qc = seeded();
  const shown = cached(qc);
  const release = slowRead(http);
  const line = staleChange(qc, 'group', shown);
  await describeGroup(qc, holdRow(qc, 'group', shown), 'x');
  release();
  await line;
  expect(cached(qc).description).toBe('x');
  await changeMembers(qc, 1, { remove: [3] });
  expect(group).toMatchObject({ description: 'x', member_ids: [] });
});

test('a rename dialog read before two writes of the page saves after them', async () => {
  const qc = seeded();
  const read = iamRowRead(qc, 'group', cached(qc));
  await describeGroup(qc, holdRow(qc, 'group', cached(qc)), 'x');
  await describeGroup(qc, holdRow(qc, 'group', cached(qc)), 'xy');
  await iamRowTarget(qc, 'group', 1).put([{ ...read.value[0], name: 'eng2' }], read.version, read.value);
  expect(group).toMatchObject({ name: 'eng2', description: 'xy' });
});

test('a rule dialog read before two writes of the page saves after them', async () => {
  const qc = seeded();
  const read = permissionsRead(qc, 'group', cached(qc));
  await changeMembers(qc, 1, { remove: [3] });
  await describeGroup(qc, holdRow(qc, 'group', cached(qc)), 'x');
  await permissionsTarget(qc, 'group', 1).put([{ id: 0, effect: 'Allow', actions: ['read'], resources: ['*'] }], read.version, read.value);
  expect(group).toMatchObject({ description: 'x', member_ids: [], permissions: [{ actions: ['read'] }] });
});

test('a rule dialog that loads while a write of the page runs follows it when the read missed it', async () => {
  const qc = seeded();
  const release = slowRead(http);
  const target = permissionsTarget(qc, 'group', 1);
  const loading = target.load();
  await changeMembers(qc, 1, { remove: [3] });
  release();
  const read = await loading;
  await target.put([{ id: 0, effect: 'Allow', actions: ['read'], resources: ['*'] }], read.version, read.value);
  expect(group).toMatchObject({ member_ids: [], permissions: [{ actions: ['read'] }] });
});

test('a bulk Disable behind a permissions save of the page, then a press refused for a rename: the line names only the rename', async () => {
  const uver = (u: IamUser) => `uh:${u.enabled}:${u.permissions.length}:${u.name}`;
  let user = { id: 4, name: 'dana', access_key_id: 'AK4', enabled: true, created_at: '', permissions: [], group_ids: [], version: '' } as unknown as IamUser;
  user.version = uver(user);
  http.on('PUT', `${USERS}/4`, (req) => {
    if (req.headers['if-match'] !== `"${user.version}"`) return STALE();
    user = { ...user, ...(req.body as Partial<IamUser>) };
    user.version = uver(user);
    return json(user);
  });
  http.on('PATCH', USERS, (req) => {
    const b = req.body as { users: Array<{ id: number; version: string }>; enabled: boolean };
    if (b.users.some((r) => r.version !== user.version)) return STALE();
    user = { ...user, enabled: b.enabled };
    user.version = uver(user);
    const answer = json({ changed: [4], users: [{ id: 4, version: user.version }] });
    user = { ...user, name: 'dana2' };
    user.version = uver(user);
    return answer;
  });
  http.on('GET', USERS, () => json([user]));
  const qc = new QueryClient();
  qc.setQueryData(qk.users.list(), [user]);
  const shown = { ...user };
  const [h1, h2, h3] = [holdRow(qc, 'user', shown), holdRow(qc, 'user', shown), holdRow(qc, 'user', shown)];
  const saving = saveUser(qc, h1, { permissions: [{ id: 1, effect: 'Allow', actions: ['*'], resources: ['*'] }] });
  const disabling = switchUsers(qc, [h2], false);
  const pressing = switchRow(qc, 'user', h3, { enabled: true }).catch((e: unknown) => e);
  await Promise.all([saving, disabling]);
  const err = await pressing;
  expect(err).toBeInstanceOf(RowStale);
  expect((err as RowStale).changed.map((c) => c.path)).toEqual(['name']);
  expect((err as Error).message).toMatch(/the user dana \(name: now dana2\) after/);
});
