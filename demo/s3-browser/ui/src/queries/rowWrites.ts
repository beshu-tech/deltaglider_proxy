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
  createMappingRule,
  deleteAuthProvider,
  deleteGroup,
  deleteMappingRule,
  deleteUser,
  getAuthProviders,
  getExternalIdentities,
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
  type CreateMappingRuleRequest,
  type ExternalIdentity,
  type IamGroup,
  type IamPermission,
  type IamUser,
  type MappingRule,
  type RowRef,
} from '../adminApi';
import { ApiError } from '../errorHandling';
import { mintHeld, RowRead, RowStale, type Change, type Laned, type Mark } from '../next/heldRow';
import type { RuleRow } from '../next/usersView';
import { Refused } from '../next/retryOffer';
import type { ListTarget } from '../next/settingWrite';
import { PROVIDER_LABELS } from '../fieldLabels';
import { CASCADE_LISTS, cascadeBody, cascadeMoved, cascadeOf, cascadeSentences, type Cascade, type CascadeKind, type CascadeLists } from '../next/deleteCascade';
import { inSentence } from '../utils';
import { qk } from './keys';

type Patch<F extends (row: RowRef, patch: never) => unknown> = Parameters<F>[1];

type Kind = 'user' | 'provider' | 'group' | 'rule';

/** One write of this page on a row: what it sent and what the proxy answered (nothing while it runs, and for a write that failed). `next` is the write after it. */
interface Link {
  sent: string | null;
  answered: string | null;
  row: unknown;
  next: Link | null;
}
/** The two ends of the chain of one row, held weakly: the last write that ended (where a read marks) and the last one queued. */
interface Ends {
  tail: WeakRef<Link>;
  settled: WeakRef<Link>;
}
const CHAINS = new WeakMap<QueryClient, Map<string, Ends>>();
const TAILS = new WeakMap<QueryClient, Map<string, Promise<void>>>();
const mapOf = <V>(all: WeakMap<QueryClient, Map<string, V>>, qc: QueryClient): Map<string, V> => {
  const held = all.get(qc);
  if (held) return held;
  const made = new Map<string, V>();
  all.set(qc, made);
  return made;
};
const newLink = (): Link => ({ sent: null, answered: null, row: undefined, next: null });
/** The map drops the chains that nothing holds once it holds this many. */
const SWEEP_AT = 64;

/** The chain of a row: a chain lives while a mark or a running write holds it, so no history is kept that nobody can ask for. */
function chainOf(qc: QueryClient, key: string): { ends: Ends; tail: Link; settled: Link } {
  const all = mapOf(CHAINS, qc);
  const ends = all.get(key);
  const tail = ends?.tail.deref();
  if (ends && tail) return { ends, tail, settled: ends.settled.deref() ?? tail };
  if (all.size >= SWEEP_AT) for (const [k, e] of all) if (!e.tail.deref()) all.delete(k);
  const first = newLink();
  const made = { tail: new WeakRef(first), settled: new WeakRef(first) };
  all.set(key, made);
  return { ends: made, tail: first, settled: first };
}

/** Where a row stands in its write lane now: a write that holds this mark follows every write of this page that has not ended yet or ends after it. */
const laneMark = (qc: QueryClient, kind: Kind, id: number): Mark => chainOf(qc, `${kind}:${id}`).settled as unknown as Mark;

const LIST_KEYS: Readonly<Record<Kind, readonly unknown[]>> = { user: qk.users.list(), provider: qk.authProviders.list(), group: qk.groups.list(), rule: qk.groupMappingRules.list() };
/** The mark of a row that is not the row the page caches now (a row a closure or an older render kept): a write that holds it is refused at its turn. */
const REFUSING = newLink() as unknown as Mark;
const REFUSED_HOLD = 'The page held an older copy of this row than it shows now, so nothing was saved';

/**
 * THE mark of a row that the page reads now. The row must be the row the page caches, so the row and the mark show the same writes of the page;
 * any other row (one that a Retry closure or an older render kept, while a write of the page ended) gets a mark that refuses: fail closed.
 */
function markOf(qc: QueryClient, kind: Kind, row: { id: number; version?: string }): Mark {
  const cached = qc.getQueryData<Array<{ id: number; version?: string }>>(LIST_KEYS[kind])?.find((r) => r.id === row.id);
  return cached && cached.version !== row.version ? REFUSING : laneMark(qc, kind, row.id);
}

/**
 * The row as the page reads it now, held with its mark in the lane. A write that runs later takes this and nothing else (a plain row is no `Held`),
 * so it follows the writes of this page that came after the read, whether or not the lane has drained since. A Retry or an Undo reuses
 * this `Held`, never a row: a row held again later is refused when a write of the page ended since (`markOf`).
 */
export const holdRow = <R extends RowRef>(qc: QueryClient, kind: Kind, row: R): Laned<R, string> => mintHeld(row, row.version, markOf(qc, kind, row));

/** The `lane` of `useHeldRow` for rows of one kind: each read of a row is marked in its write lane. */
export const laneFor =
  (qc: QueryClient, kind: Kind) =>
  (row: { id: number; version?: string }): Mark =>
    markOf(qc, kind, row);

/** The lane of a held row: its kind, id and the mark of its read. */
const laneOf = (kind: Kind, held: Laned<{ id: number }>): readonly [Kind, number, Mark] => [kind, held.row.id, held.mark];

/** A write's turn in the lane of one row: the version to send, after the writes that this page queued before it, and the record of its own answer. */
interface Turn {
  /** `row` with the version that the writes after its mark answered: a write that sent the held version hands over its answer. */
  follow: (row: RowRef) => RowRef;
  /** The row as this page last got it back: the answer of the last write that `follow` went through, else `row`. A refusal names what changed since then. */
  latest: <R extends RowRef>(row: R) => R;
  note: (sent: string, answered: string, row?: unknown) => void;
  /** `row`, the answer of this write, held at this write: an Undo of it follows only the writes of the page after it. */
  held: <R extends RowRef>(row: R) => Laned<R, string>;
}
type Turns = (kind: Kind, id: number) => Turn;

/**
 * One write at a time per row: the write starts when the writes queued ahead of it on the same rows have ended, answered or refused.
 * Its turn walks the chain of the row from the write after the mark of the held row to the write itself, in order. The mark write
 * itself is not walked: its answer was in the cache before the read (`keepRows`), so a read that still shows what it sent is another
 * admin's change, and the write is refused. A version that comes back
 * (versions are content hashes) never matches an old answer, because the walk goes by order and never looks a version up.
 * A write on several rows (a bulk Disable) waits in every lane.
 */
function inLanes<T>(qc: QueryClient, rows: ReadonlyArray<readonly [Kind, number, Mark]>, run: (turns: Turns) => Promise<T>): Promise<T> {
  if (rows.some(([, , mark]) => mark === REFUSING)) return Promise.reject(new ApiError(REFUSED_HOLD, 409, 'stale_version'));
  const tails = mapOf(TAILS, qc);
  const entries = new Map<string, { ends: Ends; mine: Link; from: Link; anchor: Link }>();
  for (const [kind, id, mark] of rows) {
    const key = `${kind}:${id}`;
    if (entries.has(key)) continue;
    const { ends, tail, settled } = chainOf(qc, key);
    const mine = newLink();
    tail.next = mine;
    ends.tail = new WeakRef(mine);
    // The anchor keeps the last ended write alive while this one runs: a read that marks meanwhile marks there.
    entries.set(key, { ends, mine, from: mark as unknown as Link, anchor: settled });
  }
  const turns: Turns = (kind, id) => {
    const e = entries.get(`${kind}:${id}`);
    if (!e) throw new Error(`No turn in the lane of the ${kind} ${id}`);
    // THE walk through the writes before this one: the version to send and the row that its answer gave.
    const walk = <R extends RowRef>(row: R): R => {
      let held = row;
      for (let n: Link | null = e.from.next; n && n !== e.mine; n = n.next) {
        if (n.answered !== null && n.sent === held.version) held = { ...((n.row ?? held) as R), version: n.answered };
      }
      return held;
    };
    return {
      follow: (row) => ({ id: row.id, version: walk(row).version }),
      latest: walk,
      note: (sent, answered, row) => {
        e.mine.sent = sent;
        e.mine.answered = answered;
        e.mine.row = row;
      },
      held: (row) => mintHeld(row, row.version, e.mine as unknown as Mark),
    };
  };
  const result = Promise.all([...entries.keys()].map((key) => tails.get(key) ?? Promise.resolve())).then(() => run(turns));
  const settled = result
    .then(
      () => undefined,
      () => undefined,
    )
    .then(() => {
      for (const [key, e] of entries) {
        e.ends.settled = new WeakRef(e.mine);
        if (tails.get(key) === settled) tails.delete(key);
      }
    });
  for (const key of entries.keys()) tails.set(key, settled);
  return result;
}

const inLane = <T>(qc: QueryClient, kind: Kind, held: Laned<{ id: number }>, run: (turn: Turn) => Promise<T>): Promise<T> => {
  const [, id, mark] = laneOf(kind, held);
  return inLanes(qc, [[kind, id, mark]], (turns) => run(turns(kind, id)));
};

async function writeRow<T extends RowRef & { id: number }>(turn: Turn, row: RowRef, patch: Record<string, unknown>, send: (row: RowRef, patch: never) => Promise<T>): Promise<T> {
  const saved = await send(row, patch as never);
  // A rotation answers the new secret once: the lane never keeps it.
  if (saved.version) turn.note(row.version, saved.version, { ...saved, secret_access_key: undefined });
  return saved;
}

/** Count of the row answers put in each cached list: a list read that sees it move lands no rows. */
const KEPT = new WeakMap<QueryClient, Map<string, number>>();
const keptOf = (qc: QueryClient, key: readonly unknown[]) => mapOf(KEPT, qc).get(JSON.stringify(key)) ?? 0;

/**
 * THE cache write of an answer of this page: a list read that started before it never lands after it, so the mark of a later read
 * (the last ended write) never lies about what the cache shows. A read in flight is cancelled and started again after the answer.
 */
async function keepRows<T>(qc: QueryClient, key: readonly unknown[], update: (rows: T[] | undefined) => T[] | undefined): Promise<void> {
  const fetching = qc.isFetching({ queryKey: key }) > 0;
  await qc.cancelQueries({ queryKey: key });
  mapOf(KEPT, qc).set(JSON.stringify(key), keptOf(qc, key) + 1);
  qc.setQueryData<T[]>(key, update);
  if (fetching) void qc.invalidateQueries({ queryKey: key });
}

const keepRow = <T extends { id: number }>(qc: QueryClient, key: readonly unknown[], saved: T) => keepRows<T>(qc, key, (rows) => rows?.map((r) => (r.id === saved.id ? saved : r)));

/** THE cache write of a list read outside the query: dropped (and the list read again) when an answer of this page landed meanwhile. */
async function readList<T>(qc: QueryClient, read: () => Promise<T[]>, key: readonly unknown[], failed: (e: unknown) => T[] | null = () => null): Promise<T[] | null> {
  const kept = keptOf(qc, key);
  const rows = await read().catch(failed);
  if (rows && keptOf(qc, key) === kept) qc.setQueryData(key, rows);
  else void qc.invalidateQueries({ queryKey: key });
  return rows;
}

async function userNow(qc: QueryClient, turn: Turn, row: RowRef, patch: Patch<typeof updateUser>) {
  const saved = await writeRow(turn, row, patch as Record<string, unknown>, updateUser);
  // A rotation answers the new secret once: it never enters the cache.
  await keepRow(qc, qk.users.list(), { ...saved, secret_access_key: undefined });
  return saved;
}

async function groupNow(qc: QueryClient, turn: Turn, row: RowRef, patch: Patch<typeof updateGroup>) {
  const saved = await writeRow(turn, row, patch as Record<string, unknown>, updateGroup);
  await keepRow(qc, qk.groups.list(), saved);
  return saved;
}

async function authProviderNow(qc: QueryClient, turn: Turn, row: RowRef, patch: Patch<typeof updateAuthProvider>) {
  const saved = await writeRow(turn, row, patch as Record<string, unknown>, updateAuthProvider);
  await keepRow(qc, qk.authProviders.list(), saved);
  return saved;
}

async function mappingRuleNow(qc: QueryClient, turn: Turn, row: RowRef, patch: Patch<typeof updateMappingRule>) {
  const saved = await writeRow(turn, row, patch as Record<string, unknown>, updateMappingRule);
  await keepRow(qc, qk.groupMappingRules.list(), saved);
  return saved;
}

export const saveUser = (qc: QueryClient, held: Laned<RowRef>, patch: Patch<typeof updateUser>) => inLane(qc, 'user', held, (turn) => userNow(qc, turn, turn.follow(held.row), patch));
export const saveGroup = (qc: QueryClient, held: Laned<RowRef>, patch: Patch<typeof updateGroup>) => inLane(qc, 'group', held, (turn) => groupNow(qc, turn, turn.follow(held.row), patch));
export const saveAuthProvider = (qc: QueryClient, held: Laned<RowRef>, patch: Patch<typeof updateAuthProvider>) => inLane(qc, 'provider', held, (turn) => authProviderNow(qc, turn, turn.follow(held.row), patch));
export const saveMappingRule = (qc: QueryClient, held: Laned<RowRef>, patch: Patch<typeof updateMappingRule>) => inLane(qc, 'rule', held, (turn) => mappingRuleNow(qc, turn, turn.follow(held.row), patch));

/** Fields that only describe the row or that the proxy works out: never part of a write. */
const META: readonly string[] = ['version', 'id', 'created_at', 'updated_at', 'extra_config_refused', 'sign_in_blocked'];
/** The fields that the version of a row leaves out (`NOT_VERSIONED` in `row_version.rs`): a change of one is no reason for a refusal, so no line names it. */
export const UNVERSIONED_FIELDS: Readonly<Record<string, readonly string[]>> = { user: ['group_ids', 'mapped_group_ids'] };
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
type Press = { read: () => Promise<Shown[]>; now: (qc: QueryClient, turn: Turn, row: RowRef, patch: Record<string, unknown>) => Promise<unknown>; remove: (row: RowRef, named?: unknown) => Promise<void>; key: readonly unknown[]; noun: string };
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
const AGAIN_DELETE = 'press Delete again';
/** What works after a read failed: a dialog that opens again reads the lists again. */
const AGAIN_OPEN = 'Close the dialog and open it again';

/** After a 409: the stored rows on the page (or a failed read), and the sentence of what is shown now. */
const afterRefusal = readList;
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
async function pressRow(qc: QueryClient, kind: keyof typeof PRESSES, held: Laned<Shown>, patch: Record<string, unknown>, again = AGAIN): Promise<void> {
  const k = pressOf(kind);
  const shown = held.row;
  // The row as this page last got it back: a refusal names what changed since then.
  let base = shown;
  try {
    await inLane(qc, kind, held, (turn) => {
      base = turn.latest(shown);
      return k.now(qc, turn, turn.follow(refOf(k, shown)), patch);
    });
  } catch (e) {
    if (!isStaleVersion(e)) throw e;
    return refusedRow(qc, k, base, again);
  }
}

/** The version of a row the page shows; none: nothing is sent. */
function refOf(k: Press, shown: Shown): RowRef {
  if (!shown.version) throw new Refused(`The proxy sent the ${k.noun}${nameOf(shown) ? ` ${nameOf(shown)}` : ''} with no version, so nothing was saved. Reload the page and press again`);
  return { id: shown.id, version: shown.version };
}

/** THE refusal of a row press: the stored rows go on the page, and a `RowStale` with the stored row names what changed. A refused delete is a `DeleteStale`: it also names the change of the rows that go with it. */
async function refusedRow(qc: QueryClient, k: Press, shown: Shown, again: string, deleted?: { moved: string; unread: string; next: Confirmed }): Promise<never> {
  const rows = await afterRefusal(qc, k.read, k.key);
  const fresh = rows?.find((r) => r.id === shown.id);
  const name = nameOf(shown);
  const verb = deleted ? 'deleted' : 'saved';
  if (rows && !fresh) throw new RowStale(`The ${k.noun}${name ? ` ${name}` : ''} was deleted by another admin, so nothing was ${verb}`, null);
  const now = fresh ? { row: fresh, version: fresh.version } : { row: shown, version: shown.version };
  // A failed read of the row names nothing as changed: one line says what is unknown.
  if (deleted && !rows) {
    const goes = deleted.unread ? ` or what goes with it` : '';
    const unread = deleted.unread ? ` and the ${deleted.unread} that go with it` : '';
    throw new DeleteStale(`Another admin changed the ${k.noun}${name ? ` ${name}` : ''}${goes} after this page showed it, so nothing was deleted. The page could not read the stored ${k.noun}${unread}: ${AGAIN_OPEN.toLowerCase()}`, now, [], deleted.next);
  }
  const userName = await memberNames(qc, shown, fresh);
  const changed = fresh ? changedFields(k.noun, shown, fresh, userName) : [];
  const head = `Another admin changed ${changedRow(k.noun, shown, fresh, userName)} after this page showed it, so nothing was ${verb}.`;
  if (!deleted) throw new RowStale(`${head} ${nowText(rows, k.noun, again)}`, now, changed);
  // A refused delete names every row its next press sends that the page did not show before.
  const too = deleted.moved ? ` What goes with it changed too: ${deleted.moved}.` : '';
  const unread = deleted.unread ? ` The page could not read the ${deleted.unread} that go with it.` : '';
  const tail = !rows ? `The page could not read the stored ${k.noun}: ${AGAIN_OPEN.toLowerCase()}` : deleted.unread ? AGAIN_OPEN : nowText(rows, k.noun, again);
  throw new DeleteStale(`${head}${too}${unread} ${tail}`, now, changed, deleted.next);
}

type Removable = { user: IamUser; group: IamGroup; provider: AuthProvider; rule: MappingRule };

const cascades = (kind: keyof Removable): kind is CascadeKind => kind !== 'rule';
/** The cached lists that a cascade reads, how to read each again, and its words. */
const CASCADE_SOURCES = {
  rules: { key: qk.groupMappingRules.list(), read: getMappingRules, words: 'mapping rules' },
  identities: { key: qk.externalIdentities.list(), read: getExternalIdentities, words: 'sign-in links' },
  groups: { key: qk.groups.list(), read: getGroups, words: 'groups' },
} as const;
const cachedLists = (qc: QueryClient): CascadeLists => ({
  rules: qc.getQueryData<MappingRule[]>(CASCADE_SOURCES.rules.key),
  identities: qc.getQueryData<ExternalIdentity[]>(CASCADE_SOURCES.identities.key),
  groups: qc.getQueryData<IamGroup[]>(CASCADE_SOURCES.groups.key),
});

/** The lanes of the rows a delete names, marked at the read that showed them: the delete follows this page's writes on them after that read. */
function cascadeLanes(qc: QueryClient, kind: CascadeKind, c: Cascade): Array<readonly [Kind, number, Mark]> {
  return kind === 'user' ? c.groups.map((g) => ['group', g.id, laneMark(qc, 'group', g.id)] as const) : c.rules.map((r) => ['rule', r.id, laneMark(qc, 'rule', r.id)] as const);
}

let makeNamed: (kind: CascadeKind, id: number, cascade: Cascade, marks: ReadonlyArray<readonly [Kind, number, Mark]>) => Named;
/** The rows a dialog of the delete of `kind` `id` showed going with it, with the lane marks of that read. Only `nameCascade` makes one, from the lists a page read. */
class Named {
  // Private fields make the type nominal: a hand-built list is no `Named`.
  private constructor(
    readonly kind: CascadeKind,
    readonly id: number,
    private readonly rows: Cascade,
    private readonly read: ReadonlyArray<readonly [Kind, number, Mark]>,
  ) {}
  get cascade(): Cascade {
    return this.rows;
  }
  get marks(): ReadonlyArray<readonly [Kind, number, Mark]> {
    return this.read;
  }
  static {
    makeNamed = (kind, id, cascade, marks) => new Named(kind, id, cascade, marks);
  }
}

/** What a delete dialog showed of the rows that go with the delete: the rows (`nameCascade`), a failed read, or nothing (still reading, or a mapping rule). */
export type Confirmed = { readonly shown: 'rows'; readonly named: Named } | { readonly shown: 'unread' } | { readonly shown: 'nothing' };
export const TAKES_NOTHING: Confirmed = { shown: 'nothing' };
/** What a dialog that has not shown the rows yet sends: the delete refuses before a request. */
export const NOT_SHOWN: Confirmed = { shown: 'nothing' };
const listWords = (kind: CascadeKind) => CASCADE_LISTS[kind].map((l) => CASCADE_SOURCES[l].words).join(' and ');
/** The line of a dialog that could not read the rows that go with a delete. */
export const unreadLine = (kind: CascadeKind) => `The page could not read the ${listWords(kind)} that go with the ${kind}`;

/** THE maker of the rows a dialog shows with a delete of `kind` `id`, from the lists it read; null when a list is missing. The delete sends exactly these. Called only here and in `cascade.ts` (guard `rowWrites.guard.test.ts`). */
export function nameCascade(qc: QueryClient, kind: CascadeKind, id: number, lists: CascadeLists): Confirmed | null {
  const c = cascadeOf(kind, id, lists);
  return c ? { shown: 'rows', named: makeNamed(kind, id, c, cascadeLanes(qc, kind, c)) } : null;
}

/** A classic confirm of a delete of `kind` `id`: the rows it takes with it, read when the confirm opens, and their lines; the delete sends `confirmed`. */
export async function confirmCascade(qc: QueryClient, kind: CascadeKind, id: number): Promise<{ lines: string[]; confirmed: Confirmed }> {
  const ensure = (l: keyof CascadeLists) => qc.ensureQueryData<unknown[]>({ queryKey: CASCADE_SOURCES[l].key, queryFn: CASCADE_SOURCES[l].read as () => Promise<unknown[]> });
  try {
    const read = await Promise.all(CASCADE_LISTS[kind].map(ensure));
    const providers = await qc.ensureQueryData({ queryKey: qk.authProviders.list(), queryFn: getAuthProviders });
    const confirmed = nameCascade(qc, kind, id, Object.fromEntries(CASCADE_LISTS[kind].map((l, i) => [l, read[i]])) as CascadeLists);
    if (confirmed?.shown !== 'rows') throw new Error('unread');
    return { lines: cascadeSentences(kind, confirmed.named.cascade, providers), confirmed };
  } catch {
    return { lines: [unreadLine(kind)], confirmed: { shown: 'unread' } };
  }
}

/** The rows a delete of `kind` `id` names after this page's own writes on them since the dialog showed them (their answers). */
function followed(kind: CascadeKind, id: number, c: Cascade, turns: Turns): Cascade {
  const rules = c.rules.map((r) => turns('rule', r.id).latest(r));
  const groups = c.groups.map((g) => turns('group', g.id).latest(g));
  return cascadeOf(kind, id, { rules, identities: c.identities, groups }) ?? c;
}
const sameCascade = (a: Cascade, b: Cascade) =>
  same(a.rules.map((r) => [r.id, r.version]), b.rules.map((r) => [r.id, r.version])) && same(a.identities.map((i) => i.id), b.identities.map((i) => i.id)) && same(a.groups.map((g) => g.id), b.groups.map((g) => g.id));
const MOVED_BEFORE_TURN = 'The rows that go with the delete changed while it waited, so nothing was deleted';

/** What one delete sent: the row as this page last got it back, and the rows it named. */
interface DeleteSent {
  base: Shown;
  cascade: Cascade | null;
}

/**
 * THE delete of an IAM row: waits in its lane and the lanes of the rows `named` holds, then sends exactly those rows (after this page's own writes on them).
 * When the page holds other rows at its turn (another admin's change landed), it sends nothing and the refusal names the change.
 */
async function deleteInLanes(qc: QueryClient, kind: keyof Removable, held: Laned<Shown>, sent: DeleteSent, named: Named | undefined): Promise<Cascade | null> {
  const k = pressOf(kind);
  const shown = held.row;
  sent.cascade = named?.cascade ?? null;
  return inLanes(qc, [laneOf(kind, held), ...(named?.marks ?? [])], async (turns) => {
    const turn = turns(kind, shown.id);
    sent.base = turn.latest(shown);
    const cascade = named && cascades(kind) ? followed(kind, shown.id, named.cascade, turns) : null;
    if (cascade) {
      sent.cascade = cascade;
      const now = cascadeOf(kind as CascadeKind, shown.id, cachedLists(qc));
      if (now && !sameCascade(now, cascade)) throw new ApiError(MOVED_BEFORE_TURN, 409, 'stale_version');
    }
    await k.remove(turn.follow(refOf(k, shown)), cascade && cascades(kind) ? cascadeBody(kind, cascade) : undefined);
    await keepRows<Shown>(qc, k.key, (rows) => rows?.filter((r) => r.id !== shown.id));
    if (cascade && cascade.rules.length > 0) await keepRows<MappingRule>(qc, CASCADE_SOURCES.rules.key, (rows) => rows?.filter((r) => !cascade.rules.some((x) => x.id === r.id)));
    if (cascade && cascade.identities.length > 0) await keepRows<ExternalIdentity>(qc, CASCADE_SOURCES.identities.key, (rows) => rows?.filter((r) => !cascade.identities.some((x) => x.id === r.id)));
    return cascade;
  });
}


/** A refused delete: the stored row, and the rows that go with it as the page read them again; the dialog shows `next`, and its next press sends it. */
export class DeleteStale<R = unknown, K = unknown> extends RowStale<R, K> {
  constructor(
    message: string,
    fresh: { row: R; version: K },
    changed: readonly Change[],
    readonly next: Confirmed,
  ) {
    super(message, fresh, changed);
  }
}

/** After a refused delete, the row and the lists read again: `moved` names the change of the rows since `sent` ('' for none), `unread` the lists the page could not read ('' for none). */
interface CascadeRefusal {
  readonly fresh: Shown;
  readonly moved: string;
  readonly unread: string;
  readonly next: Confirmed;
  /** The line when only the rows that go with the row changed. */
  readonly text: string;
}
/** Null when the row is gone, or for a row that takes nothing with it (a mapping rule). */
async function cascadeRefusal(qc: QueryClient, kind: keyof Removable, sent: DeleteSent): Promise<CascadeRefusal | null> {
  const k = pressOf(kind);
  const shown = sent.base;
  const fresh = (await afterRefusal(qc, k.read, k.key))?.find((r) => r.id === shown.id);
  if (!cascades(kind) || !fresh) return null;
  const lists = CASCADE_LISTS[kind];
  const read = await Promise.all(lists.map((l) => afterRefusal<unknown>(qc, CASCADE_SOURCES[l].read as () => Promise<unknown[]>, CASCADE_SOURCES[l].key)));
  const unread = lists.filter((_, i) => !read[i]).map((l) => CASCADE_SOURCES[l].words).join(' and ');
  const next = unread ? null : nameCascade(qc, kind, shown.id, Object.fromEntries(lists.map((l, i) => [l, read[i]])) as CascadeLists);
  const moved = next?.shown === 'rows' && sent.cascade ? cascadeMoved(sent.cascade, next.named.cascade, qc.getQueryData<AuthProvider[]>(qk.authProviders.list()) ?? []) : '';
  const name = nameOf(shown);
  const what = moved ? `Another admin changed what goes with the ${k.noun}${name ? ` ${name}` : ''}: ${moved}` : `The rows that go with the ${k.noun}${name ? ` ${name}` : ''} changed after this page showed them`;
  const again = next ? `The page shows them now: ${AGAIN_DELETE}` : `The page could not read the ${unread}: ${AGAIN_OPEN.toLowerCase()}`;
  return { fresh, moved, unread, next: next ?? { shown: 'unread' }, text: `${what}, so nothing was deleted. ${again}` };
}

/** The delete of a held IAM row from a next-UI dialog: it sends exactly the rows `confirmed` names (what the dialog shows). A refusal is a `DeleteStale` that names the change and carries what the dialog shows next. Answers those rows. */
export async function removeRow<N extends keyof Removable>(qc: QueryClient, kind: N, held: Laned<Removable[N]>, confirmed: Confirmed): Promise<Cascade | null> {
  const named = confirmedRows(kind, held.row.id, confirmed, AGAIN_OPEN);
  const sent: DeleteSent = { base: held.row, cascade: null };
  try {
    return await deleteInLanes(qc, kind, held, sent, named);
  } catch (e) {
    if (!isStaleVersion(e)) throw e;
    const refusal = await cascadeRefusal(qc, kind, sent);
    if (refusal && refusal.fresh.version === sent.base.version) throw new DeleteStale(refusal.text, { row: refusal.fresh, version: refusal.fresh.version }, [], refusal.next);
    // No refusal read (the row list failed): the dialog shows the lists as unread, and the line says how to read them.
    const unread = cascades(kind) ? (refusal?.unread ?? listWords(kind)) : '';
    return refusedRow(qc, pressOf(kind), sent.base, AGAIN_DELETE, { moved: refusal?.moved ?? '', unread, next: refusal?.next ?? (unread ? { shown: 'unread' } : TAKES_NOTHING) });
  }
}

/** A classic delete: the row version, and what its confirm showed (`confirmCascade`, or `TAKES_NOTHING` for a mapping rule). */
export type DeleteRef = RowRef & { confirmed: Confirmed };

/** The rows a delete names: only the rows its dialog showed; anything else refuses before a request. */
function confirmedRows(kind: keyof Removable, id: number, confirmed: Confirmed, again: string): Named | undefined {
  if (!cascades(kind)) return undefined;
  if (confirmed.shown === 'rows' && (confirmed.named.kind !== kind || confirmed.named.id !== id)) throw new Refused(`The page showed the rows that go with another ${confirmed.named.kind}, so nothing was deleted. ${again}`);
  if (confirmed.shown === 'rows') return confirmed.named;
  const why = confirmed.shown === 'unread' ? 'could not read' : 'did not show';
  throw new Refused(`The page ${why} the ${listWords(kind)} that go with the ${kind}, so nothing was deleted. ${again}`);
}

/** The delete of a classic row editor: the version of the row it opened and the rows the page shows with it. A changed row is a stale refusal (its banner); a change of the rows going with it is a `Refused` that names it. */
export async function deleteRowRef(qc: QueryClient, kind: keyof Removable, { confirmed, ...row }: DeleteRef): Promise<Cascade | null> {
  const named = confirmedRows(kind, row.id, confirmed, 'Press Delete again');
  const sent: DeleteSent = { base: row as unknown as Shown, cascade: null };
  try {
    return await deleteInLanes(qc, kind, holdRow(qc, kind, row as unknown as Shown), sent, named);
  } catch (e) {
    if (!isStaleVersion(e)) throw e;
    const refusal = await cascadeRefusal(qc, kind, sent);
    throw refusal && refusal.fresh.version === sent.base.version ? new Refused(refusal.text) : e;
  }
}

/** THE create of a mapping rule: the answered rule goes into the cached list, so a delete that names the rules right after sees it. */
export async function addMappingRule(qc: QueryClient, req: CreateMappingRuleRequest): Promise<MappingRule> {
  const saved = await createMappingRule(req);
  await keepRows<MappingRule>(qc, qk.groupMappingRules.list(), (rows) => (rows ? [...rows.filter((r) => r.id !== saved.id), saved] : rows));
  return saved;
}

/** Enable or Disable of one user or provider: `pressRow`. */
export const switchRow = (qc: QueryClient, kind: 'user' | 'provider', held: Laned<IamUser | AuthProvider>, patch: { enabled: boolean }) => pressRow(qc, kind, held, patch);

/**
 * THE membership write: the users to add and to remove, with the version of the group in the cache when it runs.
 * It takes an id, never a row: an Undo or Retry that runs later sends the version of the last answer, never one a closure kept.
 * The group version covers its members too: any change of the group since that read refuses the write.
 */
export async function changeMembers(qc: QueryClient, groupId: number, change: { add?: number[]; remove?: number[] }, again?: string): Promise<void> {
  const shown = qc.getQueryData<IamGroup[]>(qk.groups.list())?.find((g) => g.id === groupId);
  if (!shown) throw new Refused('The page does not show this group, so nothing was saved. Reload the page and press again');
  return pressRow(qc, 'group', holdRow(qc, 'group', shown), { ...(change.add?.length ? { add_member_ids: change.add } : {}), ...(change.remove?.length ? { remove_member_ids: change.remove } : {}) }, again);
}

/** The description of a group, saved against `from` (the group held when the admin began to type, with its mark): a refusal is a `RowStale` that names the change. */
export const describeGroup = (qc: QueryClient, from: Laned<IamGroup>, description: string) =>
  pressRow(qc, 'group', from, { description }, 'press Enter to save your text, which stays in the field');

/**
 * Enable or Disable of many users in one request, each with the version the page shows. A refusal of a stale row
 * applies none: the page shows the stored users and a sentence names the ones that changed. The answer's versions
 * go into the cache, so an Undo sends them.
 */
export async function switchUsers(qc: QueryClient, held: ReadonlyArray<Laned<IamUser>>, enabled: boolean): Promise<{ changed: number[]; users: RowRef[]; held: Array<Laned<IamUser, string>> }> {
  const shown = held.map((h) => h.row);
  if (shown.some((u) => !u.version)) throw new Refused('The proxy sent a user with no version, so nothing was saved. Reload the page and press again');
  // The versions that the request sent: what the refusal is judged against.
  let sent: readonly IamUser[] = shown;
  try {
    // One turn in the lane of each user: the writes of this page that came before the Disable are answered first.
    return await inLanes(qc, held.map((h) => laneOf('user', h)), async (turns) => {
      // The rows as this page last got them back: the noted answer keeps the writes of this page ahead of the Disable.
      const latest = new Map(shown.map((u) => [u.id, turns('user', u.id).latest(u)]));
      sent = shown.map((u) => ({ ...u, version: (latest.get(u.id) as IamUser).version }));
      const answer = await setUsersEnabled(sent, enabled);
      const now = new Map(answer.users.map((r) => [r.id, r.version]));
      const answered: Array<Laned<IamUser, string>> = [];
      sent.forEach((u) => {
        const next = now.get(u.id);
        if (!next) return;
        const row = { ...(latest.get(u.id) as IamUser), enabled, version: next };
        turns('user', u.id).note(u.version, next, row);
        answered.push(turns('user', u.id).held(row));
      });
      await keepRows<IamUser>(qc, qk.users.list(), (rows) => rows?.map((r) => (now.has(r.id) ? { ...r, enabled, version: now.get(r.id) as string } : r)));
      return { ...answer, held: answered };
    });
  } catch (e) {
    if (!isStaleVersion(e)) throw e;
    const rows = await afterRefusal(qc, getUsers, qk.users.list());
    const changed = rows ? sent.filter((u) => rows.find((r) => r.id === u.id)?.version !== u.version).map((u) => u.name) : [];
    const who = changed.length > 0 ? changed.join(', ') : 'a selected user';
    throw new Refused(`Another admin changed ${who} after this page showed it, so nothing was saved. ${nowText(rows, 'users', AGAIN)}`);
  }
}

const AGAIN_COPY = 'press Duplicate again';

/**
 * THE Duplicate User: the version of the user the page shows, and its groups with the versions the page shows
 * (the copy joins them, so it gets their rules). A refusal puts the stored rows on the page and names what changed.
 */
export async function duplicateUser(qc: QueryClient, held: Laned<IamUser>, name: string): Promise<IamUser> {
  const shown = held.row;
  if (!shown.version) throw new Refused(`The proxy sent the user ${shown.name} with no version, so nothing was saved. Reload the page and press again`);
  // What the request sent: the refusal is judged against it.
  let sent: RowRef = shown;
  let base = shown;
  let groups: IamGroup[] = [];
  let refs: RowRef[] = [];
  try {
    // A turn in the lanes of the user and of its groups: the writes of this page that came before are answered first.
    return await inLanes(qc, [laneOf('user', held), ...(shown.group_ids ?? []).map((id) => ['group', id, laneMark(qc, 'group', id)] as const)], async (turns) => {
      const turn = turns('user', shown.id);
      // Only versions the page shows: with no cached list there is nothing to send.
      groups = qc.getQueryData<IamGroup[]>(qk.groups.list()) ?? [];
      const joined = (shown.group_ids ?? []).map((id) => groups.find((g) => g.id === id));
      if (joined.some((g) => !g?.version)) throw new Refused(`The page does not show every group of the user ${shown.name}, so nothing was saved. Reload the page and press again`);
      refs = (joined as IamGroup[]).map((g) => ({ id: g.id, version: g.version }));
      sent = turn.follow(shown);
      base = turn.latest(shown);
      return cloneUser(sent, { name, groups: refs });
    });
  } catch (e) {
    if (!isStaleVersion(e)) throw e;
    const [users, fresh] = await Promise.all([afterRefusal(qc, getUsers, qk.users.list()), afterRefusal(qc, getGroups, qk.groups.list())]);
    const now = users?.find((u) => u.id === shown.id);
    if (users && !now) throw new RowStale(`The user ${shown.name} was deleted by another admin, so nothing was saved`, null);
    const was = new Set(base.group_ids ?? []);
    const moved = [...new Set([...was, ...(now?.group_ids ?? [])])].filter((id) => now && was.has(id) !== (now.group_ids ?? []).includes(id));
    const stale = refs.filter((r) => fresh && fresh.find((g) => g.id === r.id)?.version !== r.version).map((r) => r.id);
    // A group of the page that is gone from the stored list is named as the page showed it.
    const groupRow = (id: number) => {
      const was = groups.find((g) => g.id === id);
      const nowRow = fresh?.find((g) => g.id === id);
      return was ? changedRow('group', was, nowRow, namesOf(users ?? [])) : `the group ${nowRow?.name ?? `group ${id}`}`;
    };
    const what = [...(now && now.version !== sent.version ? [changedRow('user', base, now)] : []), ...[...new Set([...moved, ...stale])].map(groupRow)];
    const who = what.length > 0 ? what.join(', ') : `the user ${shown.name} or its groups`;
    const row = now ?? shown;
    throw new RowStale(`Another admin changed ${who} after this page showed it, so nothing was saved. ${nowText(users && fresh, 'users and groups', AGAIN_COPY)}`, { row, version: row.version }, now ? changedFields('user', base, now) : []);
  }
}

/** THE Duplicate Group: the version of the group the page shows; it covers the members that the copy gets. */
export async function duplicateGroup(qc: QueryClient, held: Laned<IamGroup>, name: string, copyMembers: boolean): Promise<IamGroup> {
  const shown = held.row;
  if (!shown.version) throw new Refused(`The proxy sent the group ${shown.name} with no version, so nothing was saved. Reload the page and press again`);
  let base = shown;
  try {
    return await inLane(qc, 'group', held, (turn) => {
      base = turn.latest(shown);
      return cloneGroup(turn.follow(refOf(pressOf('group'), shown)), { name, ...(copyMembers ? { copy_members: true } : {}) });
    });
  } catch (e) {
    if (!isStaleVersion(e)) throw e;
    const rows = await afterRefusal(qc, getGroups, qk.groups.list());
    const fresh = rows?.find((g) => g.id === shown.id);
    if (rows && !fresh) throw new RowStale(`The group ${shown.name} was deleted by another admin, so nothing was saved`, null);
    const row = fresh ?? shown;
    const userName = await memberNames(qc, base, fresh);
    throw new RowStale(`Another admin changed ${changedRow('group', base, fresh, userName)} after this page showed it, so nothing was saved. ${nowText(rows, 'group', AGAIN_COPY)}`, { row, version: row.version }, fresh ? changedFields('group', base, fresh, userName) : []);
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

/** The version of a row that a dialog read, with the lane mark of that read; none when the row has no version. */
const rowRead = (mark: Mark, version: string | undefined): RowRead | null => (version ? new RowRead(version, mark) : null);

/** The held row of a dialog save: its version and the mark of the read that the dialog opened or rebased on. */
const heldRead = (id: number, version: RowRead | null): Laned<RowRef, string> => {
  // A row with no version would be written with `*`: fail closed.
  if (!version) throw new Error(NO_VERSION);
  return mintHeld({ id, version: version.tag }, version.tag, version.mark);
};

/** The read of one IAM row that a dialog opens on, as `iamRowTarget` reads it: the mark is taken now, at the read. */
export const iamRowRead = <N extends keyof IamKinds>(qc: QueryClient, kind: N, row: IamKinds[N]): { value: IamKinds[N][]; version: RowRead | null } => ({ value: [asRow(kind, row)], version: rowRead(markOf(qc, kind, row), row.version) });

/** One IAM row as a list of one, with its version: the write sends the fields that differ from the base row, with If-Match. */
export function iamRowTarget<N extends keyof IamKinds>(qc: QueryClient, kind: N, id: number): ListTarget<IamKinds[N][], RowRead | null> {
  const k = KINDS[kind] as unknown as { read: () => Promise<IamKinds[N][]>; save: (qc: QueryClient, held: Laned<RowRef>, patch: Record<string, unknown>) => Promise<unknown> };
  return {
    load: async () => {
      // The mark before the read: a write of this page that ends during the read is followed if the read missed it.
      const mark = laneMark(qc, kind, id);
      const row = (await k.read()).find((r) => r.id === id);
      return row ? { value: [asRow(kind, row)], version: rowRead(mark, row.version) } : { value: [], version: null };
    },
    put: async (value, version, from) => {
      const [next, base] = [value[0] as unknown as Record<string, unknown> | undefined, from[0] as unknown as Record<string, unknown> | undefined];
      if (!next || !base) return;
      const held = heldRead(id, version);
      const patch = Object.fromEntries(Object.keys(next).filter((f) => !META.includes(f) && !same(next[f], base[f])).map((f) => [f, next[f]]));
      if (Object.keys(patch).length > 0) await checked(() => k.save(qc, held, patch));
    },
    same,
  };
}

/** A permission rule as a dialog merges it: no id (the proxy gives new ids on each write), the default effect written out. */
const ruleRow = (p: IamPermission): IamPermission => ({ id: 0, effect: p.effect ?? 'Allow', actions: p.actions, resources: p.resources, ...(p.conditions && Object.keys(p.conditions).length > 0 ? { conditions: p.conditions } : {}) });

/** The rule rows of a user or a group; a group's rules carry its members. */
const rulesOf = (row: IamUser | IamGroup): RuleRow[] => {
  const members = 'member_ids' in row ? { member_ids: [...row.member_ids].sort((a, b) => a - b) } : {};
  return row.permissions.map((p) => ({ ...ruleRow(p), ...members }));
};

/** The read of the permission rules of a user or a group that a dialog opens on, as `permissionsTarget` reads it: the mark is taken now. */
export const permissionsRead = (qc: QueryClient, kind: 'user' | 'group', row: IamUser | IamGroup): { value: RuleRow[]; version: RowRead | null } => ({ value: rulesOf(row), version: rowRead(markOf(qc, kind, row), row.version) });

/** The rule of a rule row, without the members it carries. */
export const ruleOf = ({ member_ids: _m, ...rule }: RuleRow): IamPermission => rule;

/** The permission rules of a user or a group, with the version of the row: a write replaces them all, with If-Match. */
export function permissionsTarget(qc: QueryClient, kind: 'user' | 'group', id: number): ListTarget<RuleRow[], RowRead | null> {
  return {
    load: async () => {
      // The mark before the read: a write of this page that ends during the read is followed if the read missed it.
      const mark = laneMark(qc, kind, id);
      // The page and the line that names a member change read the stored group and its members.
      const rows: Array<IamUser | IamGroup> | null =
        kind === 'user'
          ? await getUsers()
          : await readList(qc, getGroups, qk.groups.list(), (e) => {
              throw e;
            });
      const row = rows?.find((r) => r.id === id);
      if (!row) throw new Error(`The ${kind} was deleted`);
      if ('member_ids' in row) {
        const cached = qc.getQueryData<IamUser[]>(qk.users.list()) ?? [];
        if (!row.member_ids.every((m) => cached.some((u) => u.id === m))) await afterRefusal(qc, getUsers, qk.users.list());
      }
      return { value: rulesOf(row), version: rowRead(mark, row.version) };
    },
    put: async (rules, version) => {
      const held = heldRead(id, version);
      const permissions = rules.map(ruleOf);
      await checked<unknown>(() => (kind === 'user' ? saveUser(qc, held, { permissions }) : saveGroup(qc, held, { permissions })));
    },
    same,
  };
}
