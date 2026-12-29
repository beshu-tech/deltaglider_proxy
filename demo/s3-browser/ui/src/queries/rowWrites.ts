/**
 * THE update of an IAM row: send it, then put the answered row (it carries
 * the new version) into the cached list. The refetch after a write takes a
 * moment; an edit that starts in that moment must not send the old version
 * and get a 409 for the admin's own change. `rowWrites.guard.test.ts` keeps
 * the raw `update*` requests inside this file.
 *
 * A write that names the row the dialog opened with (`seen`) and that the proxy
 * refuses as stale (409) is merged here: the row is read again, and the patch is sent on the fresh version when
 * the other admin changed none of the fields that the patch changes. A field that both changed
 * to different values (and a write-only secret) throws `StaleRowError` with the fresh row
 * and the fields: the dialog keeps its draft, takes the fresh row as its base, and asks a tick
 * for each field. A tick holds only while the base still has the value it was given against.
 */
import type { QueryClient } from '@tanstack/react-query';
import {
  getAuthProviders,
  getGroups,
  getMappingRules,
  getUsers,
  isStaleVersion,
  updateAuthProvider,
  updateGroup,
  updateMappingRule,
  updateUser,
  type RowRef,
} from '../adminApi';
import { ApiError } from '../errorHandling';
import type { Tick } from '../next/settingWrite';
import { qk } from './keys';

type Patch<F extends (row: RowRef, patch: never) => unknown> = Parameters<F>[1];

/** The fields that the proxy never sends back: a patch of one replaces a value that no read shows. */
const WRITE_ONLY: readonly string[] = ['secret_access_key', 'client_secret'];
/** Fields that only describe the row: never a change of another admin to name. */
const META: readonly string[] = ['version', 'id', 'created_at', 'updated_at'];
/** Fields that make one value together: a mapping rule's predicate merges whole, never as a mix of two admins' parts. */
const UNITS: ReadonlyArray<readonly string[]> = [['match_type', 'match_field', 'match_value']];
const unitOf = (f: string): readonly string[] => UNITS.find((u) => u.includes(f)) ?? [f];

const same = (a: unknown, b: unknown) => JSON.stringify(a) === JSON.stringify(b);

export interface RowOptions {
  /** The row as the dialog opened with it: the fields of the patch are judged against it. Absent: the row passed is the one that the user saw. */
  seen?: object;
  /** The user's ticks: each lets your value replace the other admin's while the base holds the value it was given against. */
  accept?: readonly Tick[];
}

/** What a tick of `field` is given against: the base value, or for a write-only secret the base version. */
export function rowTickBase(base: object, field: string): unknown {
  const row = base as Record<string, unknown>;
  return WRITE_ONLY.includes(field) ? `version:${String(row.version)}` : row[field];
}

/** The row changed after the dialog opened, and the patch changes fields that the other admin changed too. The dialog rebases onto `fresh`. */
class StaleRowError<T> extends ApiError {
  constructor(
    cause: ApiError,
    /** The row as the proxy holds it now: the dialog's next base. */
    readonly fresh: T,
    /** The fields that both admins changed (or a write-only secret) with no tick given against `fresh`. */
    readonly conflicts: string[],
    /** The fields that only the other admin changed: their value stays. */
    readonly kept: string[],
  ) {
    super(cause.message, cause.status, cause.code, cause.detail, cause.reason, cause.entity);
  }
}

const fieldName = (f: string) => f.replace(/_/g, ' ').replace(/^./, (c) => c.toUpperCase());

/** What the dialog tells after a `StaleRowError`: names only, never a value. */
function staleRowText(noun: string, e: StaleRowError<unknown>): string {
  const parts = [`Another admin changed this ${noun} after you opened this dialog, so nothing was saved`];
  if (e.kept.length > 0) parts.push(`Their change stays: ${e.kept.map(fieldName).join(', ')}`);
  if (e.conflicts.length > 0) parts.push(`You both changed: ${e.conflicts.map(fieldName).join(', ')}. Tick each one that your value must replace, then save again`);
  else parts.push(`Your changes are kept: save again to add them to the stored ${noun}`);
  return parts.join('. ');
}

export const staleFieldLabel = fieldName;

/** What a row dialog keeps after a `StaleRowError`: the row it opened with and the fields that need a tick. */
export interface StaleRow<T> {
  origin: T;
  conflicts: string[];
}

/** The dialog's next state after a refused save: the fresh row as its base, the first origin kept, and the sentence to show. Null for any other error. */
export function rebaseRow<T>(e: unknown, origin: T, noun: string): { held: T; stale: StaleRow<T>; text: string } | null {
  if (!(e instanceof StaleRowError)) return null;
  return { held: e.fresh as T, stale: { origin, conflicts: e.conflicts }, text: staleRowText(noun, e) };
}

interface Merge {
  /** Cannot be judged: a field of the patch is not in the row that the user saw. */
  unknown: boolean;
  /** Fields that both admins changed (a unit names each field that either side changed) with no tick given against `base`. */
  pending: string[];
  patch: Record<string, unknown>;
  kept: string[];
}

/** `patch` as a merge onto `base` (the row now) when the user saw `seen`: the fields that the user changes, and which of them the other admin changed too. */
function mergePatch(seen: Record<string, unknown>, base: Record<string, unknown>, patch: Record<string, unknown>, accept: readonly Tick[]): Merge {
  const moved = base.version !== seen.version;
  const yours = (f: string) => f in patch && (WRITE_ONLY.includes(f) || !(f in seen) || !same(patch[f], seen[f]));
  const theirs = (f: string) => (WRITE_ONLY.includes(f) ? moved : !same(base[f], seen[f]));
  // A unit that you changed is sent whole.
  const changed = [...new Set(Object.keys(patch).filter(yours).flatMap((f) => unitOf(f).filter((g) => g in patch)))];
  const unknown = changed.some((f) => !WRITE_ONLY.includes(f) && !(f in seen));
  const conflicts = new Set<string>();
  for (const unit of new Set(changed.map(unitOf))) {
    const clash = unit.some((f) => WRITE_ONLY.includes(f)) ? moved : unit.some(theirs) && unit.some((f) => f in patch && !same(base[f], patch[f]));
    if (clash) for (const f of unit) if (yours(f) || theirs(f)) conflicts.add(f);
  }
  const holds = (f: string) => accept.some((t) => t.path === f && same(t.base, rowTickBase(base, f)));
  const pending = [...conflicts].filter((f) => !holds(f));
  const kept = Object.keys(base).filter((k) => !META.includes(k) && k in seen && !changed.includes(k) && !same(base[k], seen[k]));
  return { unknown, pending, patch: Object.fromEntries(changed.map((f) => [f, patch[f]])), kept };
}

async function writeRow<T extends RowRef & { id: number }>(
  row: RowRef,
  patch: Record<string, unknown>,
  opts: RowOptions,
  send: (row: RowRef, patch: never) => Promise<T>,
  readFresh: () => Promise<T[]>,
): Promise<T> {
  let base: RowRef = row;
  const known = opts.seen !== undefined;
  const seen = (opts.seen ?? row) as Record<string, unknown>;
  let stale: ApiError | null = null;
  for (let attempt = 0; ; attempt++) {
    let body = patch;
    if (known) {
      // Every attempt judges the ticks against the base it sends on: a field that moved since the tick is pending again.
      const m = mergePatch(seen, base as unknown as Record<string, unknown>, patch, opts.accept ?? []);
      if (stale && m.unknown) throw stale;
      if (m.pending.length > 0 || (stale && attempt > 1)) throw new StaleRowError(stale ?? new ApiError('The row changed', 409, 'stale_version'), base as T, m.pending, m.kept);
      body = m.patch;
    }
    try {
      return await send(base, body as never);
    } catch (e) {
      if (!isStaleVersion(e) || !known || !base.version) throw e;
      const fresh = (await readFresh()).find((r) => r.id === base.id);
      if (!fresh || fresh.version === base.version) throw e;
      stale = e as ApiError;
      base = fresh;
    }
  }
}

function keepRow<T extends { id: number }>(qc: QueryClient, key: readonly unknown[], saved: T): void {
  qc.setQueryData<T[]>(key, (rows) => rows?.map((r) => (r.id === saved.id ? saved : r)));
}

export async function saveUser(qc: QueryClient, row: RowRef, patch: Patch<typeof updateUser>, opts: RowOptions = {}) {
  const saved = await writeRow(row, patch as Record<string, unknown>, opts, updateUser, getUsers);
  // A rotation answers the new secret once: it never enters the cache.
  keepRow(qc, qk.users.list(), { ...saved, secret_access_key: undefined });
  return saved;
}

export async function saveGroup(qc: QueryClient, row: RowRef, patch: Patch<typeof updateGroup>, opts: RowOptions = {}) {
  const saved = await writeRow(row, patch as Record<string, unknown>, opts, updateGroup, getGroups);
  keepRow(qc, qk.groups.list(), saved);
  return saved;
}

export async function saveAuthProvider(qc: QueryClient, row: RowRef, patch: Patch<typeof updateAuthProvider>, opts: RowOptions = {}) {
  const saved = await writeRow(row, patch as Record<string, unknown>, opts, updateAuthProvider, getAuthProviders);
  keepRow(qc, qk.authProviders.list(), saved);
  return saved;
}

export async function saveMappingRule(qc: QueryClient, row: RowRef, patch: Patch<typeof updateMappingRule>, opts: RowOptions = {}) {
  const saved = await writeRow(row, patch as Record<string, unknown>, opts, updateMappingRule, getMappingRules);
  keepRow(qc, qk.groupMappingRules.list(), saved);
  return saved;
}
