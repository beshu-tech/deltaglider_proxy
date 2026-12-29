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
  ConfigConflictError,
  getAuthProviders,
  getGroups,
  getMappingRules,
  getUsers,
  isStaleVersion,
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
import { Refused } from '../next/retryOffer';
import type { ListTarget } from '../next/settingWrite';
import { qk } from './keys';

type Patch<F extends (row: RowRef, patch: never) => unknown> = Parameters<F>[1];

async function writeRow<T extends RowRef & { id: number }>(row: RowRef, patch: Record<string, unknown>, send: (row: RowRef, patch: never) => Promise<T>): Promise<T> {
  return send(row, patch as never);
}

function keepRow<T extends { id: number }>(qc: QueryClient, key: readonly unknown[], saved: T): void {
  qc.setQueryData<T[]>(key, (rows) => rows?.map((r) => (r.id === saved.id ? saved : r)));
}

export async function saveUser(qc: QueryClient, row: RowRef, patch: Patch<typeof updateUser>) {
  const saved = await writeRow(row, patch as Record<string, unknown>, updateUser);
  // A rotation answers the new secret once: it never enters the cache.
  keepRow(qc, qk.users.list(), { ...saved, secret_access_key: undefined });
  return saved;
}

export async function saveGroup(qc: QueryClient, row: RowRef, patch: Patch<typeof updateGroup>) {
  const saved = await writeRow(row, patch as Record<string, unknown>, updateGroup);
  keepRow(qc, qk.groups.list(), saved);
  return saved;
}

export async function saveAuthProvider(qc: QueryClient, row: RowRef, patch: Patch<typeof updateAuthProvider>) {
  const saved = await writeRow(row, patch as Record<string, unknown>, updateAuthProvider);
  keepRow(qc, qk.authProviders.list(), saved);
  return saved;
}

export async function saveMappingRule(qc: QueryClient, row: RowRef, patch: Patch<typeof updateMappingRule>) {
  const saved = await writeRow(row, patch as Record<string, unknown>, updateMappingRule);
  keepRow(qc, qk.groupMappingRules.list(), saved);
  return saved;
}

/** Fields that only describe the row or that the proxy works out: never part of a write. */
const META: readonly string[] = ['version', 'id', 'created_at', 'updated_at', 'extra_config_refused', 'sign_in_blocked'];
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

const SWITCHES = {
  user: { read: getUsers, save: saveUser, key: qk.users.list(), noun: 'user' },
  provider: { read: getAuthProviders, save: saveAuthProvider, key: qk.authProviders.list(), noun: 'provider' },
} as const;
const FIELD_LABELS: Record<string, string> = { issuer_url: 'Issuer URL', client_id: 'Client ID', client_secret: 'Client secret', extra_config: 'Network setting', access_key_id: 'Access key ID', group_ids: 'Groups', display_name: 'Display name' };
const fieldLabel = (f: string) => FIELD_LABELS[f] ?? f.charAt(0).toUpperCase() + f.slice(1).replace(/_/g, ' ');

/** The fields of a row that differ between two reads, as labels: only what a page shows, never a value. */
export function changedFields(shown: object, fresh: object): string[] {
  const [a, b] = [shown as Record<string, unknown>, fresh as Record<string, unknown>];
  return [...new Set([...Object.keys(a), ...Object.keys(b)])].filter((f) => !META.includes(f) && f !== 'secret_access_key' && !same(a[f], b[f])).map(fieldLabel);
}

/**
 * THE one-click write of a user or a provider (Enable, Disable): it sends the version of the row the page shows.
 * A refusal puts the stored row on the page and throws a sentence that names what changed; nothing is sent until the admin presses again.
 */
export async function switchRow<N extends keyof typeof SWITCHES>(qc: QueryClient, kind: N, shown: IamUser | AuthProvider, patch: { enabled: boolean }): Promise<void> {
  const k = SWITCHES[kind] as unknown as { read: () => Promise<Array<IamUser | AuthProvider>>; save: (qc: QueryClient, row: RowRef, patch: { enabled: boolean }) => Promise<unknown>; key: readonly unknown[]; noun: string };
  const name = 'display_name' in shown && shown.display_name ? shown.display_name : shown.name;
  if (!shown.version) throw new Refused(`The proxy sent the ${k.noun} ${name} with no version, so nothing was saved. Reload the page and press again`);
  try {
    await k.save(qc, { id: shown.id, version: shown.version }, patch);
  } catch (e) {
    if (!isStaleVersion(e)) throw e;
    const rows = await k.read().catch(() => null);
    if (rows) qc.setQueryData(k.key, rows);
    else void qc.invalidateQueries({ queryKey: k.key });
    const fresh = rows?.find((r) => r.id === shown.id);
    if (rows && !fresh) throw new Refused(`The ${k.noun} ${name} was deleted by another admin, so nothing was saved`);
    const fields = fresh ? changedFields(shown, fresh) : [];
    const what = fields.length > 0 ? ` (${fields.join(', ')})` : '';
    throw new Refused(`Another admin changed the ${k.noun} ${name}${what} after this page showed it, so nothing was saved. The page shows the stored ${k.noun} now: press again to apply your change`);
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

/** The read of the permission rules of a user or a group that a dialog opens on, as `permissionsTarget` reads it. */
export const permissionsRead = (row: IamUser | IamGroup): { value: IamPermission[]; version: string | null } => ({ value: row.permissions.map(ruleRow), version: row.version ?? null });

/** The permission rules of a user or a group, with the version of the row: a write replaces them all, with If-Match. */
export function permissionsTarget(qc: QueryClient, kind: 'user' | 'group', id: number): ListTarget<IamPermission[], string | null> {
  return {
    load: async () => {
      const rows: Array<IamUser | IamGroup> = kind === 'user' ? await getUsers() : await getGroups();
      const row = rows.find((r) => r.id === id);
      if (!row) throw new Error(`The ${kind} was deleted`);
      return permissionsRead(row);
    },
    put: async (permissions, version) => {
      if (!version) throw new Error(NO_VERSION);
      const row = { id, version };
      await checked<unknown>(() => (kind === 'user' ? saveUser(qc, row, { permissions }) : saveGroup(qc, row, { permissions })));
    },
    same,
  };
}
