/**
 * THE update of an IAM row: send it, then put the answered row (it carries
 * the new version) into the cached list. The refetch after a write takes a
 * moment; an edit that starts in that moment must not send the old version
 * and get a 409 for the admin's own change. `rowWrites.guard.test.ts` keeps
 * the raw `update*` requests inside this file.
 *
 * A row dialog edits a row through `iamRowTarget` or `permissionsTarget`: the
 * one merge path of `next/settingWrite.ts` (`saveRow`), with the row version
 * of the dialog's base in If-Match. A refusal (409) is a `ConfigConflictError`
 * there, so the dialog rebases and keeps its draft.
 */
import type { QueryClient } from '@tanstack/react-query';
import {
  cloneGroup,
  cloneUser,
  ConfigConflictError,
  deleteAuthProvider,
  deleteGroup,
  deleteMappingRule,
  deleteUser,
  getAuthProviders,
  getGroups,
  getMappingRules,
  getUsers,
  isStaleVersion,
  setUsersEnabled,
  updateAuthProvider,
  updateGroup,
  updateMappingRule,
  updateUser,
  type AuthProvider,
  type IamGroup,
  type IamPermission,
  type IamUser,
  type MappingRule,
  type RowRef,
} from '../adminApi';
import { RowStale, type Change, type Held } from '../next/heldRow';
import type { RuleRow } from '../next/usersView';
import { Refused } from '../next/retryOffer';
import type { ListTarget } from '../next/settingWrite';
import { PROVIDER_LABELS } from '../fieldLabels';
import { inSentence } from '../utils';
import { qk } from './keys';

type Patch<F extends (row: RowRef, patch: never) => unknown> = Parameters<F>[1];

type Kind = 'user' | 'provider' | 'group' | 'rule';
type Lanes = { tails: Map<string, Promise<void>>; answered: Map<string, string> };
const LANES = new WeakMap<QueryClient, Lanes>();
const lanesOf = (qc: QueryClient): Lanes => {
  const held = LANES.get(qc);
  if (held) return held;
  const made: Lanes = { tails: new Map(), answered: new Map() };
  LANES.set(qc, made);
  return made;
};
const ANSWERED_MAX = 256;

/** One write at a time per row: the next one starts when the one before it has ended, answered or refused. */
function inLane<T>(qc: QueryClient, kind: Kind, id: number, job: () => Promise<T>): Promise<T> {
  const { tails } = lanesOf(qc);
  const lane = `${kind}:${id}`;
  const run = (tails.get(lane) ?? Promise.resolve()).then(() => job());
  const tail = run.then(
    () => undefined,
    () => undefined,
  );
  tails.set(lane, tail);
  void tail.then(() => {
    if (tails.get(lane) === tail) tails.delete(lane);
  });
  return run;
}

/** The answer of this page's own write moves the version of its row: a later write that holds the old one sends the new one. */
function learn(qc: QueryClient, kind: Kind, row: RowRef, saved: { version?: string }): void {
  if (!saved.version || saved.version === row.version) return;
  const { answered } = lanesOf(qc);
  answered.set(`${kind}:${row.id}:${row.version}`, saved.version);
  if (answered.size > ANSWERED_MAX) answered.delete(answered.keys().next().value as string);
}

/** The version of a row after this page's own writes: a change of another admin is not in the chain, so it still refuses. */
function followed(qc: QueryClient, kind: Kind, row: RowRef): RowRef {
  const { answered } = lanesOf(qc);
  let version = row.version;
  for (let hops = 0; hops < ANSWERED_MAX; hops++) {
    const next = answered.get(`${kind}:${row.id}:${version}`);
    if (!next) break;
    version = next;
  }
  return { id: row.id, version };
}

async function writeRow<T extends RowRef & { id: number }>(qc: QueryClient, kind: Kind, row: RowRef, patch: Record<string, unknown>, send: (row: RowRef, patch: never) => Promise<T>): Promise<T> {
  const saved = await send(row, patch as never);
  learn(qc, kind, row, saved);
  return saved;
}

function keepRow<T extends { id: number }>(qc: QueryClient, key: readonly unknown[], saved: T): void {
  qc.setQueryData<T[]>(key, (rows) => rows?.map((r) => (r.id === saved.id ? saved : r)));
}

async function userNow(qc: QueryClient, row: RowRef, patch: Patch<typeof updateUser>) {
  const saved = await writeRow(qc, 'user', row, patch as Record<string, unknown>, updateUser);
  // A rotation answers the new secret once: it never enters the cache.
  keepRow(qc, qk.users.list(), { ...saved, secret_access_key: undefined });
  return saved;
}

async function groupNow(qc: QueryClient, row: RowRef, patch: Patch<typeof updateGroup>) {
  const saved = await writeRow(qc, 'group', row, patch as Record<string, unknown>, updateGroup);
  keepRow(qc, qk.groups.list(), saved);
  return saved;
}

async function authProviderNow(qc: QueryClient, row: RowRef, patch: Patch<typeof updateAuthProvider>) {
  const saved = await writeRow(qc, 'provider', row, patch as Record<string, unknown>, updateAuthProvider);
  keepRow(qc, qk.authProviders.list(), saved);
  return saved;
}

async function mappingRuleNow(qc: QueryClient, row: RowRef, patch: Patch<typeof updateMappingRule>) {
  const saved = await writeRow(qc, 'rule', row, patch as Record<string, unknown>, updateMappingRule);
  keepRow(qc, qk.groupMappingRules.list(), saved);
  return saved;
}

export const saveUser = (qc: QueryClient, row: RowRef, patch: Patch<typeof updateUser>) => inLane(qc, 'user', row.id, () => userNow(qc, row, patch));
export const saveGroup = (qc: QueryClient, row: RowRef, patch: Patch<typeof updateGroup>) => inLane(qc, 'group', row.id, () => groupNow(qc, row, patch));
export const saveAuthProvider = (qc: QueryClient, row: RowRef, patch: Patch<typeof updateAuthProvider>) => inLane(qc, 'provider', row.id, () => authProviderNow(qc, row, patch));
export const saveMappingRule = (qc: QueryClient, row: RowRef, patch: Patch<typeof updateMappingRule>) => inLane(qc, 'rule', row.id, () => mappingRuleNow(qc, row, patch));

/** Fields that only describe the row or that the proxy works out: never part of a write. */
const META: readonly string[] = ['version', 'id', 'created_at', 'updated_at', 'extra_config_refused', 'sign_in_blocked'];
/** The fields that the version of a row leaves out (`NOT_VERSIONED` in `row_version.rs`): a change of one is no reason for a refusal, so no line names it. */
export const UNVERSIONED_FIELDS: Readonly<Record<string, readonly string[]>> = { user: ['group_ids'], provider: ['updated_at'] };
const same = (a: unknown, b: unknown) => JSON.stringify(a) === JSON.stringify(b);

const NO_VERSION = 'The proxy sent this row with no version, so nothing was saved. Close the dialog and open it again';

/** A stale version is a refusal of the list write: the dialog rebases. */
async function checked<T>(write: () => Promise<T>): Promise<T> {
  try {
    return await write();
  } catch (e) {
    throw isStaleVersion(e) ? new ConfigConflictError('The row changed after the dialog read it', null) : e;
  }
}

const PRESSES = {
  user: { read: getUsers, now: userNow, remove: deleteUser, key: qk.users.list(), noun: 'user' },
  provider: { read: getAuthProviders, now: authProviderNow, remove: deleteAuthProvider, key: qk.authProviders.list(), noun: 'provider' },
  group: { read: getGroups, now: groupNow, remove: deleteGroup, key: qk.groups.list(), noun: 'group' },
  rule: { read: getMappingRules, now: mappingRuleNow, remove: deleteMappingRule, key: qk.groupMappingRules.list(), noun: 'rule' },
} as const;
type Press = { read: () => Promise<Shown[]>; now: (qc: QueryClient, row: RowRef, patch: Record<string, unknown>) => Promise<unknown>; remove: (row: RowRef) => Promise<void>; key: readonly unknown[]; noun: string };
const pressOf = (kind: keyof typeof PRESSES) => PRESSES[kind] as unknown as Press;
const FIELD_LABELS: Record<string, string> = { ...PROVIDER_LABELS, access_key_id: 'Access key ID', group_ids: 'Groups', member_ids: 'Members' };
const fieldLabel = (f: string) => inSentence(FIELD_LABELS[f] ?? f.replace(/_/g, ' '));

/** The name of a user for a sentence; a user that no read names is named by its id. */
type UserName = (id: number) => string;
const namesOf = (users: readonly IamUser[]): UserName => (id) => users.find((u) => u.id === id)?.name ?? `user ${id}`;

/** The user names for the members that moved between two group reads: the cached users, or a read when the cache lacks one. */
async function memberNames(qc: QueryClient, was: Shown, now: Shown | undefined): Promise<UserName> {
  const cached = qc.getQueryData<IamUser[]>(qk.users.list()) ?? [];
  const [a, b] = [('member_ids' in was ? was.member_ids : []) ?? [], (now && 'member_ids' in now ? now.member_ids : []) ?? []];
  const moved = [...a.filter((id) => !b.includes(id)), ...b.filter((id) => !a.includes(id))];
  if (moved.every((id) => cached.some((u) => u.id === id))) return namesOf(cached);
  return namesOf((await afterRefusal(qc, getUsers, qk.users.list())) ?? cached);
}

/** "dana joined, bob left": who joined and who left between two member lists; empty when none moved. */
function memberMoves(was: unknown, now: unknown, userName: UserName): string {
  const [a, b] = [new Set(Array.isArray(was) ? (was as number[]) : []), new Set(Array.isArray(now) ? (now as number[]) : [])];
  const joined = [...b].filter((id) => !a.has(id)).map((id) => `${userName(id)} joined`);
  const left = [...a].filter((id) => !b.has(id)).map((id) => `${userName(id)} left`);
  return [...joined, ...left].join(', ');
}

/** `memberMoves` named from the cached users. */
export const membersMoved = (qc: QueryClient, was: readonly number[], now: readonly number[]): string => memberMoves(was, now, namesOf(qc.getQueryData<IamUser[]>(qk.users.list()) ?? []));

/** "members: dana joined, bob left": who joined and who left between two member lists. */
function membersLabel(was: unknown, now: unknown, userName: UserName): string {
  const moves = memberMoves(was, now, userName);
  return moves ? `${fieldLabel('member_ids')}: ${moves}` : fieldLabel('member_ids');
}

/** The fields of a row that differ between two reads, with labels: only what a page shows; a new name is shown, as it is how the page finds the row. */
function changedFields(noun: string, shown: object, fresh: object, userName: UserName = (id) => `user ${id}`): Change[] {
  const [a, b] = [shown as Record<string, unknown>, fresh as Record<string, unknown>];
  const label = (f: string) => (f === 'name' && typeof b.name === 'string' ? `${fieldLabel(f)}: now ${b.name}` : f === 'member_ids' ? membersLabel(a[f], b[f], userName) : fieldLabel(f));
  return [...new Set([...Object.keys(a), ...Object.keys(b)])]
    .filter((f) => !META.includes(f) && !(UNVERSIONED_FIELDS[noun] ?? []).includes(f) && f !== 'secret_access_key' && !same(a[f], b[f]))
    .map((f) => ({ path: f, label: label(f) }));
}

/** THE words for one row that another admin changed: "the user u-a (Permissions)", the fields as `changedFields` names them. */
function changedRow(noun: string, shown: Shown, fresh: Shown | undefined, userName?: UserName): string {
  const fields = fresh ? changedFields(noun, shown, fresh, userName) : [];
  const name = nameOf(shown);
  return `the ${noun}${name ? ` ${name}` : ''}${fields.length > 0 ? ` (${fields.map((f) => f.label).join(', ')})` : ''}`;
}

type Shown = IamUser | AuthProvider | IamGroup | MappingRule;
const nameOf = (row: Shown) => ('display_name' in row && row.display_name ? row.display_name : 'name' in row ? row.name : '');
const AGAIN = 'press again to apply your change';

/** After a 409: the stored rows on the page (or a failed read), and the sentence of what is shown now. */
async function afterRefusal<T extends { id: number }>(qc: QueryClient, read: () => Promise<T[]>, key: readonly unknown[]): Promise<T[] | null> {
  const rows = await read().catch(() => null);
  if (rows) qc.setQueryData(key, rows);
  else void qc.invalidateQueries({ queryKey: key });
  return rows;
}
/** After a refused save of a classic form: the stored row read again, and the words for what changed since `read` ("the group dev (members: bob joined)"). */
export async function staleChange(qc: QueryClient, kind: 'user' | 'provider' | 'group', read: Shown): Promise<string> {
  const k = pressOf(kind);
  const fresh = (await afterRefusal(qc, k.read, k.key))?.find((r) => r.id === read.id);
  return changedRow(k.noun, read, fresh, fresh ? await memberNames(qc, read, fresh) : undefined);
}

const nowText = (rows: unknown, noun: string, again: string) => (rows ? `The page shows the stored ${noun} now: ${again}` : `The page could not read the stored ${noun}: reload the page, check it, and ${again}`);

/**
 * THE one-click write of an IAM row (Enable, Disable, a member added or removed): it sends the version of the row the page shows.
 * It waits for the writes of this page that came before it on the same row, and sends the version that they answered.
 * A refusal puts the stored row on the page and throws a sentence that names what changed; nothing is sent until the admin presses again.
 */
async function pressRow(qc: QueryClient, kind: keyof typeof PRESSES, shown: Shown, patch: Record<string, unknown>, again = AGAIN): Promise<void> {
  const k = pressOf(kind);
  try {
    await inLane(qc, kind, shown.id, () => k.now(qc, followed(qc, kind, refOf(k, shown)), patch));
  } catch (e) {
    if (!isStaleVersion(e)) throw e;
    return refusedRow(qc, k, shown, again);
  }
}

/** The version of a row the page shows; none: nothing is sent. */
function refOf(k: Press, shown: Shown): RowRef {
  if (!shown.version) throw new Refused(`The proxy sent the ${k.noun}${nameOf(shown) ? ` ${nameOf(shown)}` : ''} with no version, so nothing was saved. Reload the page and press again`);
  return { id: shown.id, version: shown.version };
}

/** THE refusal of a row press: the stored rows go on the page, and a `RowStale` with the stored row names what changed. */
async function refusedRow(qc: QueryClient, k: Press, shown: Shown, again: string): Promise<never> {
  const rows = await afterRefusal(qc, k.read, k.key);
  const fresh = rows?.find((r) => r.id === shown.id);
  const name = nameOf(shown);
  if (rows && !fresh) throw new RowStale(`The ${k.noun}${name ? ` ${name}` : ''} was deleted by another admin, so nothing was saved`, null);
  const now = fresh ? { row: fresh, version: fresh.version } : { row: shown, version: shown.version };
  const userName = await memberNames(qc, shown, fresh);
  throw new RowStale(`Another admin changed ${changedRow(k.noun, shown, fresh, userName)} after this page showed it, so nothing was saved. ${nowText(rows, k.noun, again)}`, now, fresh ? changedFields(k.noun, shown, fresh, userName) : []);
}

type Removable = { user: IamUser; group: IamGroup; provider: AuthProvider; rule: MappingRule };

/** THE delete of a held IAM row: the version of the row the dialog shows; a refusal holds the stored row and names what changed. */
export async function removeRow<N extends keyof Removable>(qc: QueryClient, kind: N, held: Held<Removable[N]>): Promise<void> {
  const k = pressOf(kind);
  const shown = held.row;
  try {
    await inLane(qc, kind, shown.id, () => k.remove(followed(qc, kind, refOf(k, shown))));
  } catch (e) {
    if (!isStaleVersion(e)) throw e;
    return refusedRow(qc, k, shown, 'press Delete again');
  }
  qc.setQueryData<Shown[]>(k.key, (rows) => rows?.filter((r) => r.id !== shown.id));
}

/** The delete of a classic row editor: the version of the row it opened; a refusal shows its stale banner (no merge base). */
export const deleteRowRef = (qc: QueryClient, kind: keyof Removable, row: RowRef) => inLane(qc, kind, row.id, () => pressOf(kind).remove(row));

/** Enable or Disable of one user or provider: `pressRow`. */
export const switchRow = (qc: QueryClient, kind: 'user' | 'provider', shown: IamUser | AuthProvider, patch: { enabled: boolean }) => pressRow(qc, kind, shown, patch);

/**
 * THE membership write: the users to add and to remove, with the version of the group in the cache when it runs.
 * It takes an id, never a row: an Undo or Retry that runs later sends the version of the last answer, never one a closure kept.
 * The group version covers its members too: any change of the group since that read refuses the write.
 */
export async function changeMembers(qc: QueryClient, groupId: number, change: { add?: number[]; remove?: number[] }, again?: string): Promise<void> {
  const shown = qc.getQueryData<IamGroup[]>(qk.groups.list())?.find((g) => g.id === groupId);
  if (!shown) throw new Refused('The page does not show this group, so nothing was saved. Reload the page and press again');
  return pressRow(qc, 'group', shown, { ...(change.add?.length ? { add_member_ids: change.add } : {}), ...(change.remove?.length ? { remove_member_ids: change.remove } : {}) }, again);
}

/** The description of a group, saved against `from` (the group as it was when the admin began to type): a refusal is a `RowStale` that names the change. */
export const describeGroup = (qc: QueryClient, from: IamGroup, description: string) =>
  pressRow(qc, 'group', from, { description }, 'press Enter to save your text, which stays in the field');

/**
 * Enable or Disable of many users in one request, each with the version the page shows. A refusal of a stale row
 * applies none: the page shows the stored users and a sentence names the ones that changed. The answer's versions
 * go into the cache, so an Undo sends them.
 */
export async function switchUsers(qc: QueryClient, shown: readonly IamUser[], enabled: boolean): Promise<{ changed: number[]; users: RowRef[] }> {
  if (shown.some((u) => !u.version)) throw new Refused('The proxy sent a user with no version, so nothing was saved. Reload the page and press again');
  try {
    const answer = await setUsersEnabled(shown, enabled);
    const now = new Map(answer.users.map((r) => [r.id, r.version]));
    qc.setQueryData<IamUser[]>(qk.users.list(), (rows) => rows?.map((r) => (now.has(r.id) ? { ...r, enabled, version: now.get(r.id) as string } : r)));
    return answer;
  } catch (e) {
    if (!isStaleVersion(e)) throw e;
    const rows = await afterRefusal(qc, getUsers, qk.users.list());
    const changed = rows ? shown.filter((u) => rows.find((r) => r.id === u.id)?.version !== u.version).map((u) => u.name) : [];
    const who = changed.length > 0 ? changed.join(', ') : 'a selected user';
    throw new Refused(`Another admin changed ${who} after this page showed it, so nothing was saved. ${nowText(rows, 'users', AGAIN)}`);
  }
}

const AGAIN_COPY = 'press Duplicate again';

/**
 * THE Duplicate User: the version of the user the page shows, and its groups with the versions the page shows
 * (the copy joins them, so it gets their rules). A refusal puts the stored rows on the page and names what changed.
 */
export async function duplicateUser(qc: QueryClient, held: Held<IamUser>, name: string): Promise<IamUser> {
  const shown = held.row;
  if (!shown.version) throw new Refused(`The proxy sent the user ${shown.name} with no version, so nothing was saved. Reload the page and press again`);
  // Only versions the page shows: with no cached list there is nothing to send.
  const groups = qc.getQueryData<IamGroup[]>(qk.groups.list()) ?? [];
  const joined = (shown.group_ids ?? []).map((id) => groups.find((g) => g.id === id));
  if (joined.some((g) => !g?.version)) throw new Refused(`The page does not show every group of the user ${shown.name}, so nothing was saved. Reload the page and press again`);
  const refs = (joined as IamGroup[]).map((g) => ({ id: g.id, version: g.version }));
  try {
    return await cloneUser(shown, { name, groups: refs });
  } catch (e) {
    if (!isStaleVersion(e)) throw e;
    const [users, fresh] = await Promise.all([afterRefusal(qc, getUsers, qk.users.list()), afterRefusal(qc, getGroups, qk.groups.list())]);
    const now = users?.find((u) => u.id === shown.id);
    if (users && !now) throw new RowStale(`The user ${shown.name} was deleted by another admin, so nothing was saved`, null);
    const was = new Set(shown.group_ids ?? []);
    const moved = [...new Set([...was, ...(now?.group_ids ?? [])])].filter((id) => now && was.has(id) !== (now.group_ids ?? []).includes(id));
    const stale = refs.filter((r) => fresh && fresh.find((g) => g.id === r.id)?.version !== r.version).map((r) => r.id);
    // A group of the page that is gone from the stored list is named as the page showed it.
    const groupRow = (id: number) => {
      const was = groups.find((g) => g.id === id);
      const nowRow = fresh?.find((g) => g.id === id);
      return was ? changedRow('group', was, nowRow, namesOf(users ?? [])) : `the group ${nowRow?.name ?? `group ${id}`}`;
    };
    const what = [...(now && now.version !== shown.version ? [changedRow('user', shown, now)] : []), ...[...new Set([...moved, ...stale])].map(groupRow)];
    const who = what.length > 0 ? what.join(', ') : `the user ${shown.name} or its groups`;
    const row = now ?? shown;
    throw new RowStale(`Another admin changed ${who} after this page showed it, so nothing was saved. ${nowText(users && fresh, 'users and groups', AGAIN_COPY)}`, { row, version: row.version }, now ? changedFields('user', shown, now) : []);
  }
}

/** THE Duplicate Group: the version of the group the page shows; it covers the members that the copy gets. */
export async function duplicateGroup(qc: QueryClient, held: Held<IamGroup>, name: string, copyMembers: boolean): Promise<IamGroup> {
  const shown = held.row;
  if (!shown.version) throw new Refused(`The proxy sent the group ${shown.name} with no version, so nothing was saved. Reload the page and press again`);
  try {
    return await inLane(qc, 'group', shown.id, () => cloneGroup(followed(qc, 'group', refOf(pressOf('group'), shown)), { name, ...(copyMembers ? { copy_members: true } : {}) }));
  } catch (e) {
    if (!isStaleVersion(e)) throw e;
    const rows = await afterRefusal(qc, getGroups, qk.groups.list());
    const fresh = rows?.find((g) => g.id === shown.id);
    if (rows && !fresh) throw new RowStale(`The group ${shown.name} was deleted by another admin, so nothing was saved`, null);
    const row = fresh ?? shown;
    const userName = await memberNames(qc, shown, fresh);
    throw new RowStale(`Another admin changed ${changedRow('group', shown, fresh, userName)} after this page showed it, so nothing was saved. ${nowText(rows, 'group', AGAIN_COPY)}`, { row, version: row.version }, fresh ? changedFields('group', shown, fresh, userName) : []);
  }
}

interface IamKinds {
  provider: AuthProvider;
  rule: MappingRule;
  group: IamGroup;
}
const KINDS = {
  provider: { read: getAuthProviders, save: saveAuthProvider },
  rule: { read: getMappingRules, save: saveMappingRule },
  group: { read: getGroups, save: saveGroup },
} as const;

/** A row as a dialog merges it: no version or write time (the list carries the version); a provider's client secret is a field even when none is stored. */
const asRow = <T>(kind: keyof IamKinds, row: T): T => {
  const { version: _v, updated_at: _u, ...rest } = row as T & { version?: unknown; updated_at?: unknown };
  return (kind === 'provider' ? { ...rest, client_secret: (row as AuthProvider).client_secret ?? null } : rest) as T;
};

/** The read of one IAM row that a dialog opens on, as `iamRowTarget` reads it. */
export const iamRowRead = <N extends keyof IamKinds>(kind: N, row: IamKinds[N]): { value: IamKinds[N][]; version: string | null } => ({ value: [asRow(kind, row)], version: row.version ?? null });

/** One IAM row as a list of one, with its version: the write sends the fields that differ from the base row, with If-Match. */
export function iamRowTarget<N extends keyof IamKinds>(qc: QueryClient, kind: N, id: number): ListTarget<IamKinds[N][], string | null> {
  const k = KINDS[kind] as unknown as { read: () => Promise<IamKinds[N][]>; save: (qc: QueryClient, row: RowRef, patch: Record<string, unknown>) => Promise<unknown> };
  return {
    load: async () => {
      const row = (await k.read()).find((r) => r.id === id);
      return row ? iamRowRead(kind, row) : { value: [], version: null };
    },
    put: async (value, version, from) => {
      const [next, base] = [value[0] as unknown as Record<string, unknown> | undefined, from[0] as unknown as Record<string, unknown> | undefined];
      if (!next || !base) return;
      // A row with no version would be written with `*`: fail closed.
      if (!version) throw new Error(NO_VERSION);
      const patch = Object.fromEntries(Object.keys(next).filter((f) => !META.includes(f) && !same(next[f], base[f])).map((f) => [f, next[f]]));
      if (Object.keys(patch).length > 0) await checked(() => k.save(qc, { id, version }, patch));
    },
    same,
  };
}

/** A permission rule as a dialog merges it: no id (the proxy gives new ids on each write), the default effect written out. */
const ruleRow = (p: IamPermission): IamPermission => ({ id: 0, effect: p.effect ?? 'Allow', actions: p.actions, resources: p.resources, ...(p.conditions && Object.keys(p.conditions).length > 0 ? { conditions: p.conditions } : {}) });

/** The read of the permission rules of a user or a group that a dialog opens on, as `permissionsTarget` reads it; a group's rules carry its members. */
export const permissionsRead = (row: IamUser | IamGroup): { value: RuleRow[]; version: string | null } => {
  const members = 'member_ids' in row ? { member_ids: [...row.member_ids].sort((a, b) => a - b) } : {};
  return { value: row.permissions.map((p) => ({ ...ruleRow(p), ...members })), version: row.version ?? null };
};

/** The rule of a rule row, without the members it carries. */
export const ruleOf = ({ member_ids: _m, ...rule }: RuleRow): IamPermission => rule;

/** The permission rules of a user or a group, with the version of the row: a write replaces them all, with If-Match. */
export function permissionsTarget(qc: QueryClient, kind: 'user' | 'group', id: number): ListTarget<RuleRow[], string | null> {
  return {
    load: async () => {
      const rows: Array<IamUser | IamGroup> = kind === 'user' ? await getUsers() : await getGroups();
      const row = rows.find((r) => r.id === id);
      if (!row) throw new Error(`The ${kind} was deleted`);
      if ('member_ids' in row) {
        // The page and the line that names a member change read the stored group and its members.
        qc.setQueryData(qk.groups.list(), rows);
        const cached = qc.getQueryData<IamUser[]>(qk.users.list()) ?? [];
        if (!row.member_ids.every((m) => cached.some((u) => u.id === m))) await afterRefusal(qc, getUsers, qk.users.list());
      }
      return permissionsRead(row);
    },
    put: async (rules, version) => {
      if (!version) throw new Error(NO_VERSION);
      const row = { id, version };
      const permissions = rules.map(ruleOf);
      await checked<unknown>(() => (kind === 'user' ? saveUser(qc, row, { permissions }) : saveGroup(qc, row, { permissions })));
    },
    same,
  };
}
