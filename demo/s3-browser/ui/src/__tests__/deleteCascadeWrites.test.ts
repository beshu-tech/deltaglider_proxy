// A delete names the rows that go with it, as the page shows them; the page's own writes never make its delete stale.
import { QueryClient, QueryObserver } from '@tanstack/react-query';
import { beforeEach, expect, test, vi } from 'vitest';
import { getMappingRules, type AuthProvider, type ExternalIdentity, type IamGroup, type IamUser, type MappingRule } from '../adminApi';
import { RowStale } from '../next/heldRow';
import { Refused } from '../next/retryOffer';
import { qk } from '../queries/keys';
import { addMappingRule, changeMembers, confirmCascade, DeleteStale, deleteRowRef, holdRow, nameCascade, NOT_SHOWN, removeRow, saveMappingRule, switchUsers, TAKES_NOTHING, type Confirmed } from '../queries/rowWrites';
import { json, mockFetch, type RecordedRequest } from '../test/fetchMock';

const API = '/_/api/admin';
const STALE = () => json({ error: 'stale_version', message: 'stale' }, 409);

let groups: IamGroup[];
let users: IamUser[];
let providers: AuthProvider[];
let rules: MappingRule[];
let links: ExternalIdentity[];
let nextRule: number;

const gv = (g: IamGroup) => `g:${g.name}:${g.member_ids.join(',')}`;
const uv = (u: IamUser) => `u:${u.name}:${u.enabled}`;
const rv = (r: MappingRule) => `r:${r.id}:${r.match_value}:${r.group_id}`;
const pv = (p: AuthProvider) => `p:${p.name}:${p.enabled}`;
const same = (a: number[], b: number[]) => JSON.stringify([...a].sort()) === JSON.stringify([...b].sort());
const sameRules = (sent: Array<{ id: number; version: string }>, stored: MappingRule[]) => same(sent.map((r) => r.id), stored.map((r) => r.id)) && sent.every((r) => stored.find((s) => s.id === r.id)?.version === r.version);
const idOf = (req: RecordedRequest) => Number(req.path.split('/').pop());

let http: ReturnType<typeof mockFetch>;
beforeEach(() => {
  http = mockFetch();
  groups = [{ id: 1, name: 'eng', description: '', permissions: [], member_ids: [4], created_at: '', version: '' }];
  users = [{ id: 4, name: 'dana', access_key_id: 'AK4', enabled: true, created_at: '', permissions: [], group_ids: [1], version: '' } as IamUser];
  providers = [{ id: 2, name: 'corp', provider_type: 'oidc', enabled: true, priority: 0, scopes: 'openid', created_at: '', updated_at: '', version: '' } as unknown as AuthProvider];
  rules = [{ id: 10, provider_id: 2, priority: 0, match_type: 'email_domain', match_field: 'email', match_value: 'example.com', group_id: 1, created_at: '', version: '' }];
  links = [{ id: 20, user_id: 4, provider_id: 2, issuer: '', external_sub: 's-20', email: 'dana@example.com', created_at: '' }];
  nextRule = 11;
  const stamp = () => {
    groups.forEach((g) => (g.version = gv(g)));
    users.forEach((u) => (u.version = uv(u)));
    rules.forEach((r) => (r.version = rv(r)));
    providers.forEach((p) => (p.version = pv(p)));
  };
  stamp();
  http.on('GET', `${API}/groups`, () => json(groups));
  http.on('GET', `${API}/users`, () => json(users));
  http.on('GET', `${API}/ext-auth/providers`, () => json(providers));
  http.on('GET', `${API}/ext-auth/mappings`, () => json(rules));
  http.on('GET', `${API}/ext-auth/identities`, () => json(links));
  http.on('PUT', /\/_\/api\/admin\/groups\/\d+$/, (req) => {
    const g = groups.find((x) => x.id === idOf(req))!;
    if (req.headers['if-match'] !== `"${g.version}"`) return STALE();
    const b = req.body as { remove_member_ids?: number[] };
    g.member_ids = g.member_ids.filter((m) => !(b.remove_member_ids ?? []).includes(m));
    users.forEach((u) => (u.group_ids = groups.filter((x) => x.member_ids.includes(u.id)).map((x) => x.id)));
    stamp();
    return json(g);
  });
  http.on('PATCH', `${API}/users`, (req) => {
    const b = req.body as { users: Array<{ id: number; version: string }>; enabled: boolean };
    if (b.users.some((r) => users.find((u) => u.id === r.id)?.version !== r.version)) return STALE();
    b.users.forEach((r) => (users.find((u) => u.id === r.id)!.enabled = b.enabled));
    stamp();
    return json({ changed: b.users.map((r) => r.id), users: users.map((u) => ({ id: u.id, version: u.version })) });
  });
  http.on('PUT', /\/ext-auth\/mappings\/\d+$/, (req) => {
    const r = rules.find((x) => x.id === idOf(req))!;
    if (req.headers['if-match'] !== `"${r.version}"`) return STALE();
    Object.assign(r, req.body);
    stamp();
    return json(r);
  });
  http.on('POST', `${API}/ext-auth/mappings`, (req) => {
    const r = { id: nextRule++, priority: 0, match_field: 'email', created_at: '', version: '', ...(req.body as object) } as MappingRule;
    rules.push(r);
    stamp();
    return json(r, 201);
  });
  http.on('DELETE', /\/ext-auth\/mappings\/\d+$/, (req) => {
    const r = rules.find((x) => x.id === idOf(req));
    if (!r || req.headers['if-match'] !== `"${r.version}"`) return STALE();
    rules = rules.filter((x) => x !== r);
    return new Response(null, { status: 204 });
  });
  http.on('DELETE', /\/_\/api\/admin\/groups\/\d+$/, (req) => {
    const g = groups.find((x) => x.id === idOf(req))!;
    const b = req.body as { mapping_rules: Array<{ id: number; version: string }> };
    if (req.headers['if-match'] !== `"${g.version}"` || !sameRules(b.mapping_rules, rules.filter((r) => r.group_id === g.id))) return STALE();
    groups = groups.filter((x) => x !== g);
    rules = rules.filter((r) => r.group_id !== g.id);
    return new Response(null, { status: 204 });
  });
  http.on('DELETE', /\/_\/api\/admin\/users\/\d+$/, (req) => {
    const u = users.find((x) => x.id === idOf(req))!;
    const b = req.body as { groups: number[]; identities: number[] };
    if (req.headers['if-match'] !== `"${u.version}"` || !same(b.groups, u.group_ids ?? []) || !same(b.identities, links.filter((l) => l.user_id === u.id).map((l) => l.id))) return STALE();
    users = users.filter((x) => x !== u);
    return new Response(null, { status: 204 });
  });
  http.on('DELETE', /\/ext-auth\/providers\/\d+$/, (req) => {
    const p = providers.find((x) => x.id === idOf(req))!;
    const b = req.body as { mapping_rules: Array<{ id: number; version: string }>; identities: number[] };
    if (req.headers['if-match'] !== `"${p.version}"` || !sameRules(b.mapping_rules, rules.filter((r) => r.provider_id === p.id)) || !same(b.identities, links.filter((l) => l.provider_id === p.id).map((l) => l.id))) return STALE();
    providers = providers.filter((x) => x !== p);
    return new Response(null, { status: 204 });
  });
});

/** A page that read every list. */
const seeded = () => {
  const qc = new QueryClient();
  const copy = <T>(rows: T[]) => rows.map((r) => ({ ...r }));
  qc.setQueryData(qk.groups.list(), copy(groups));
  qc.setQueryData(qk.users.list(), copy(users));
  qc.setQueryData(qk.authProviders.list(), copy(providers));
  qc.setQueryData(qk.groupMappingRules.list(), copy(rules));
  qc.setQueryData(qk.externalIdentities.list(), copy(links));
  return qc;
};
const cached = <T extends { id: number }>(qc: QueryClient, key: readonly unknown[], id: number) => qc.getQueryData<T[]>(key)!.find((r) => r.id === id)!;
/** What a delete dialog that opens now shows: the rows the cached lists give. */
const shownNow = (qc: QueryClient, kind: 'group' | 'user' | 'provider', id: number): Confirmed =>
  nameCascade(qc, kind, id, { rules: qc.getQueryData(qk.groupMappingRules.list()), identities: qc.getQueryData(qk.externalIdentities.list()), groups: qc.getQueryData(qk.groups.list()) }) ?? NOT_SHOWN;
/** The rows the dialog shows after a refusal: its next press sends them. */
const nextOf = (err: unknown): Confirmed => (err as DeleteStale).next;
const sentBody = (path: RegExp) => http.calls.filter((c) => c.method === 'DELETE' && path.test(c.path)).map((c) => c.body);

test('a group delete sends the rules the page shows, and the cache drops them with the group', async () => {
  const qc = seeded();
  const cascade = await removeRow(qc, 'group', holdRow(qc, 'group', cached<IamGroup>(qc, qk.groups.list(), 1)), shownNow(qc, 'group', 1));
  expect(sentBody(/groups\/1$/)).toEqual([{ mapping_rules: [{ id: 10, version: 'r:10:example.com:1' }] }]);
  expect(cascade?.rules.map((r) => r.id)).toEqual([10]);
  expect(qc.getQueryData<MappingRule[]>(qk.groupMappingRules.list())).toEqual([]);
});

test('own write: a user removed from its group on this page, then Delete User: accepted on the first press', async () => {
  const qc = seeded();
  await changeMembers(qc, 1, { remove: [4] });
  await removeRow(qc, 'user', holdRow(qc, 'user', cached<IamUser>(qc, qk.users.list(), 4)), shownNow(qc, 'user', 4));
  expect(sentBody(/users\/4$/)).toEqual([{ groups: [], identities: [20] }]);
  expect(users).toEqual([]);
});

test('own write: a bulk Disable, then Delete User: accepted on the first press', async () => {
  const qc = seeded();
  await switchUsers(qc, [holdRow(qc, 'user', cached<IamUser>(qc, qk.users.list(), 4))], false);
  await removeRow(qc, 'user', holdRow(qc, 'user', cached<IamUser>(qc, qk.users.list(), 4)), shownNow(qc, 'user', 4));
  expect(http.callsTo('DELETE', `${API}/users/4`).map((c) => c.headers['if-match'])).toEqual(['"u:dana:false"']);
  expect(users).toEqual([]);
});

test('own writes on rules: an edit, an add and a delete, then Delete Provider and Delete Group: accepted on the first press', async () => {
  const qc = seeded();
  await saveMappingRule(qc, holdRow(qc, 'rule', cached<MappingRule>(qc, qk.groupMappingRules.list(), 10)), { match_value: 'example.org' });
  await addMappingRule(qc, { provider_id: 2, priority: 0, match_type: 'email_exact', match_field: 'email', match_value: 'bob@example.org', group_id: 1 });
  await removeRow(qc, 'provider', holdRow(qc, 'provider', cached<AuthProvider>(qc, qk.authProviders.list(), 2)), shownNow(qc, 'provider', 2));
  expect(sentBody(/providers\/2$/)).toEqual([{ mapping_rules: [{ id: 10, version: 'r:10:example.org:1' }, { id: 11, version: 'r:11:bob@example.org:1' }], identities: [20] }]);
  expect(providers).toEqual([]);
  // The provider's rules left the cache with it; a rule of all providers stays and its delete is its own.
  rules = [{ id: 12, provider_id: null, priority: 0, match_type: 'email_domain', match_field: 'email', match_value: 'x.io', group_id: 1, created_at: '', version: 'r:12:x.io:1' }];
  qc.setQueryData(qk.groupMappingRules.list(), rules.map((r) => ({ ...r })));
  await removeRow(qc, 'rule', holdRow(qc, 'rule', cached<MappingRule>(qc, qk.groupMappingRules.list(), 12)), TAKES_NOTHING);
  await removeRow(qc, 'group', holdRow(qc, 'group', cached<IamGroup>(qc, qk.groups.list(), 1)), shownNow(qc, 'group', 1));
  expect(sentBody(/groups\/1$/)).toEqual([{ mapping_rules: [] }]);
});

test('classic delete: the row it opened and the rows the page shows with it', async () => {
  const qc = seeded();
  await changeMembers(qc, 1, { remove: [4] });
  const { confirmed } = await confirmCascade(qc, 'user', 4);
  await deleteRowRef(qc, 'user', { id: 4, version: cached<IamUser>(qc, qk.users.list(), 4).version, confirmed });
  expect(sentBody(/users\/4$/)).toEqual([{ groups: [], identities: [20] }]);
});

test('another admin adds a rule after the page read the rules: the delete is refused, the line names the rule, the second press deletes it', async () => {
  const qc = seeded();
  rules.push({ id: 11, provider_id: 2, priority: 0, match_type: 'email_exact', match_field: 'email', match_value: 'eve@example.com', group_id: 1, created_at: '', version: 'r:11:eve@example.com:1' });
  const err = await removeRow(qc, 'group', holdRow(qc, 'group', cached<IamGroup>(qc, qk.groups.list(), 1)), shownNow(qc, 'group', 1)).catch((e: unknown) => e);
  expect(err).toBeInstanceOf(RowStale);
  expect((err as RowStale).message).toBe(
    'Another admin changed what goes with the group eng: a mapping rule was added: email is eve@example.com (corp), so nothing was deleted. The page shows them now: press Delete again',
  );
  expect(groups).toHaveLength(1);
  expect((err as RowStale<IamGroup>).fresh?.row.id).toBe(1);
  await removeRow(qc, 'group', holdRow(qc, 'group', cached<IamGroup>(qc, qk.groups.list(), 1)), nextOf(err));
  expect(sentBody(/groups\/1$/)).toHaveLength(2);
  expect(groups).toEqual([]);
});

test('another admin edits a rule: the classic refusal names the edit', async () => {
  const qc = seeded();
  const { confirmed } = await confirmCascade(qc, 'group', 1);
  rules[0].match_value = 'example.net';
  rules[0].version = rv(rules[0]);
  await expect(deleteRowRef(qc, 'group', { id: 1, version: groups[0].version, confirmed })).rejects.toThrow(
    new Refused('Another admin changed what goes with the group: the mapping rule email domain is example.com (corp) changed to email domain is example.net (corp), so nothing was deleted. The page shows them now: press Delete again'),
  );
});

test('a dialog that did not show the rules sends no delete', async () => {
  const qc = seeded();
  qc.removeQueries({ queryKey: qk.groupMappingRules.list() });
  await expect(removeRow(qc, 'group', holdRow(qc, 'group', cached<IamGroup>(qc, qk.groups.list(), 1)), NOT_SHOWN)).rejects.toThrow(/did not show the mapping rules that go with the group, so nothing was deleted. Close the dialog and open it again/);
  expect(sentBody(/groups\/1$/)).toEqual([]);
});

test('classic: a confirm that could not read the rules sends no delete, also when the cache gets them later', async () => {
  const qc = seeded();
  http.on('GET', `${API}/ext-auth/providers`, () => json({ error: 'internal', message: 'internal server error' }, 500));
  qc.removeQueries({ queryKey: qk.authProviders.list() });
  const { lines, confirmed } = await confirmCascade(qc, 'group', 1);
  expect(lines).toEqual(['The page could not read the mapping rules that go with the group']);
  // Another admin adds a rule, and a refetch puts it in the cache while the confirm is open.
  rules.push({ id: 11, provider_id: 2, priority: 0, match_type: 'email_exact', match_field: 'email', match_value: 'eve@example.com', group_id: 1, created_at: '', version: 'r:11:eve@example.com:1' });
  qc.setQueryData(qk.groupMappingRules.list(), rules.map((r) => ({ ...r })));
  await expect(deleteRowRef(qc, 'group', { id: 1, version: groups[0].version, confirmed })).rejects.toThrow(
    new Refused('The page could not read the mapping rules that go with the group, so nothing was deleted. Press Delete again'),
  );
  expect(sentBody(/groups\/1$/)).toEqual([]);
  expect(rules).toHaveLength(2);
});

test('another admin changes the group and adds a rule: the refusal reads both, so the second press deletes', async () => {
  const qc = seeded();
  groups[0].member_ids = [];
  groups[0].version = gv(groups[0]);
  rules.push({ id: 11, provider_id: 2, priority: 0, match_type: 'email_exact', match_field: 'email', match_value: 'eve@example.com', group_id: 1, created_at: '', version: 'r:11:eve@example.com:1' });
  const err = await removeRow(qc, 'group', holdRow(qc, 'group', cached<IamGroup>(qc, qk.groups.list(), 1)), shownNow(qc, 'group', 1)).catch((e: unknown) => e);
  expect(err).toBeInstanceOf(RowStale);
  // The second press sends rule 11, so this refusal names it.
  expect((err as RowStale).message).toMatch(/^Another admin changed the group eng \(members: dana left\) after this page showed it, so nothing was deleted\. What goes with it changed too: .*eve@example\.com/);
  await removeRow(qc, 'group', holdRow(qc, 'group', cached<IamGroup>(qc, qk.groups.list(), 1)), nextOf(err));
  expect(sentBody(/groups\/1$/)[1]).toEqual({ mapping_rules: [{ id: 10, version: 'r:10:example.com:1' }, { id: 11, version: 'r:11:eve@example.com:1' }] });
  expect(groups).toEqual([]);
});

test('another admin switches the user off and adds a sign-in link: the refusal names the link the second press sends', async () => {
  const qc = seeded();
  users[0].enabled = false;
  users[0].version = uv(users[0]);
  links.push({ id: 21, user_id: 4, provider_id: 2, issuer: '', external_sub: 's-21', email: 'eve@example.com', created_at: '' });
  const err = await removeRow(qc, 'user', holdRow(qc, 'user', cached<IamUser>(qc, qk.users.list(), 4)), shownNow(qc, 'user', 4)).catch((e: unknown) => e);
  expect(err).toBeInstanceOf(RowStale);
  expect((err as RowStale).message).toMatch(/so nothing was deleted\. What goes with it changed too: .*eve@example\.com/);
  await removeRow(qc, 'user', holdRow(qc, 'user', cached<IamUser>(qc, qk.users.list(), 4)), nextOf(err));
  expect(sentBody(/users\/4$/)[1]).toEqual({ groups: [1], identities: [20, 21] });
  expect(users).toEqual([]);
});

test('another admin switches the provider off and adds a rule: the refusal names the rule the second press sends', async () => {
  const qc = seeded();
  providers[0].enabled = false;
  providers[0].version = pv(providers[0]);
  rules.push({ id: 11, provider_id: 2, priority: 0, match_type: 'email_exact', match_field: 'email', match_value: 'eve@example.com', group_id: 1, created_at: '', version: 'r:11:eve@example.com:1' });
  const err = await removeRow(qc, 'provider', holdRow(qc, 'provider', cached<AuthProvider>(qc, qk.authProviders.list(), 2)), shownNow(qc, 'provider', 2)).catch((e: unknown) => e);
  expect(err).toBeInstanceOf(RowStale);
  expect((err as RowStale).message).toMatch(/so nothing was deleted\. What goes with it changed too: .*eve@example\.com/);
  await removeRow(qc, 'provider', holdRow(qc, 'provider', cached<AuthProvider>(qc, qk.authProviders.list(), 2)), nextOf(err));
  expect(sentBody(/providers\/2$/)[1]).toEqual({ mapping_rules: [{ id: 10, version: 'r:10:example.com:1' }, { id: 11, version: 'r:11:eve@example.com:1' }], identities: [20] });
  expect(providers).toEqual([]);
});

const R11 = () => ({ id: 11, provider_id: 2, priority: 0, match_type: 'email_exact', match_field: 'email', match_value: 'eve@example.com', group_id: 1, created_at: '', version: 'r:11:eve@example.com:1' }) as MappingRule;
const R12 = () => ({ id: 12, provider_id: 2, priority: 0, match_type: 'email_exact', match_field: 'email', match_value: 'mallory@example.com', group_id: 1, created_at: '', version: 'r:12:mallory@example.com:1' }) as MappingRule;

test('the group and its rules change, the rules read fails once, and the open dialog refetches them: the next press sends nothing', async () => {
  const qc = seeded();
  // The open dialog observes the rules: a failed read makes it refetch them at once.
  const unsub = new QueryObserver(qc, { queryKey: qk.groupMappingRules.list(), queryFn: getMappingRules, retry: false }).subscribe(() => {});
  let fail = true;
  http.on('GET', `${API}/ext-auth/mappings`, () => (fail ? ((fail = false), json({ error: 'internal', message: 'internal server error' }, 500)) : json(rules)));
  groups[0].member_ids = [];
  groups[0].version = gv(groups[0]);
  rules.push(R11());
  const err = await removeRow(qc, 'group', holdRow(qc, 'group', cached<IamGroup>(qc, qk.groups.list(), 1)), shownNow(qc, 'group', 1)).catch((e: unknown) => e);
  expect((err as Error).message).toBe('Another admin changed the group eng (members: dana left) after this page showed it, so nothing was deleted. The page could not read the mapping rules that go with it. Close the dialog and open it again');
  await vi.waitFor(() => expect(qc.getQueryData<MappingRule[]>(qk.groupMappingRules.list())!.map((r) => r.id)).toEqual([10, 11]));
  await expect(removeRow(qc, 'group', holdRow(qc, 'group', cached<IamGroup>(qc, qk.groups.list(), 1)), nextOf(err))).rejects.toThrow(/could not read the mapping rules that go with the group, so nothing was deleted/);
  expect(sentBody(/groups\/1$/)).toHaveLength(1);
  expect(rules).toHaveLength(2);
  unsub();
});

test('a refetch after a refusal adds a rule: the next press sends the rules the refusal named, and the proxy refusal names the new one', async () => {
  const qc = seeded();
  groups[0].member_ids = [];
  groups[0].version = gv(groups[0]);
  rules.push(R11());
  const err = await removeRow(qc, 'group', holdRow(qc, 'group', cached<IamGroup>(qc, qk.groups.list(), 1)), shownNow(qc, 'group', 1)).catch((e: unknown) => e);
  expect((err as Error).message).toMatch(/eve@example\.com/);
  rules.push(R12());
  await qc.fetchQuery({ queryKey: qk.groupMappingRules.list(), queryFn: getMappingRules, staleTime: 0 });
  const again = await removeRow(qc, 'group', holdRow(qc, 'group', cached<IamGroup>(qc, qk.groups.list(), 1)), nextOf(err)).catch((e: unknown) => e);
  expect(again).toBeInstanceOf(DeleteStale);
  expect((again as Error).message).toBe('Another admin changed what goes with the group eng: a mapping rule was added: email is mallory@example.com (corp), so nothing was deleted. The page shows them now: press Delete again');
  expect(sentBody(/groups\/1$/)).toHaveLength(1);
  expect(rules).toHaveLength(3);
  await removeRow(qc, 'group', holdRow(qc, 'group', cached<IamGroup>(qc, qk.groups.list(), 1)), nextOf(again));
  expect(sentBody(/groups\/1$/)[1]).toEqual({ mapping_rules: [{ id: 10, version: 'r:10:example.com:1' }, { id: 11, version: 'r:11:eve@example.com:1' }, { id: 12, version: 'r:12:mallory@example.com:1' }] });
});

test('a delete that waits behind a write of this page while a refetch adds a rule sends nothing, and the refusal names the rule', async () => {
  const qc = seeded();
  let open!: () => void;
  const gate = new Promise<void>((r) => (open = r));
  http.on('PUT', /\/_\/api\/admin\/groups\/\d+$/, (req) => () =>
    gate.then(() => {
      const g = groups.find((x) => x.id === idOf(req))!;
      g.version = `${gv(g)}:d`;
      return json(g);
    }),
  );
  const write = changeMembers(qc, 1, { add: [], remove: [] }).catch((e: unknown) => e);
  const shown = shownNow(qc, 'group', 1);
  const del = removeRow(qc, 'group', holdRow(qc, 'group', cached<IamGroup>(qc, qk.groups.list(), 1)), shown).catch((e: unknown) => e);
  rules.push(R12());
  qc.setQueryData(qk.groupMappingRules.list(), rules.map((r) => ({ ...r })));
  open();
  await write;
  const err = await del;
  expect(err).toBeInstanceOf(DeleteStale);
  expect((err as Error).message).toMatch(/^Another admin changed what goes with the group eng: a mapping rule was added: email is mallory@example\.com/);
  expect(sentBody(/groups\/1$/)).toEqual([]);
  expect(rules).toHaveLength(2);
});

test('the rows a dialog showed for one user do not delete another user: refused before a request', async () => {
  users.push({ id: 5, name: 'bob', access_key_id: 'AK5', enabled: true, created_at: '', permissions: [], group_ids: [], version: 'u:bob:true' } as IamUser);
  const qc = seeded();
  const dana = shownNow(qc, 'user', 4);
  await expect(removeRow(qc, 'user', holdRow(qc, 'user', cached<IamUser>(qc, qk.users.list(), 5)), dana)).rejects.toThrow(
    new Refused('The page showed the rows that go with another user, so nothing was deleted. Close the dialog and open it again'),
  );
  await expect(deleteRowRef(qc, 'group', { id: 1, version: groups[0].version, confirmed: dana })).rejects.toThrow(/showed the rows that go with another user, so nothing was deleted/);
  expect(http.calls.filter((c) => c.method === 'DELETE')).toEqual([]);
});

test('the group read fails after a refusal: the dialog shows the rules as unread, and the line says what works', async () => {
  const qc = seeded();
  groups[0].member_ids = [];
  groups[0].version = gv(groups[0]);
  http.on('GET', `${API}/groups`, () => json({ error: 'internal', message: 'internal server error' }, 500));
  const err = await removeRow(qc, 'group', holdRow(qc, 'group', cached<IamGroup>(qc, qk.groups.list(), 1)), shownNow(qc, 'group', 1)).catch((e: unknown) => e);
  expect((err as Error).message).toBe('Another admin changed the group eng or what goes with it after this page showed it, so nothing was deleted. The page could not read the stored group and the mapping rules that go with it: close the dialog and open it again');
  expect(nextOf(err)).toEqual({ shown: 'unread' });
  await expect(removeRow(qc, 'group', holdRow(qc, 'group', cached<IamGroup>(qc, qk.groups.list(), 1)), nextOf(err))).rejects.toThrow(/could not read the mapping rules that go with the group, so nothing was deleted\. Close the dialog and open it again/);
  expect(sentBody(/groups\/1$/)).toHaveLength(1);
});
