/**
 * THE update of an IAM row: send it, then put the answered row (it carries
 * the new version) into the cached list. The refetch after a write takes a
 * moment; an edit that starts in that moment must not send the old version
 * and get a 409 for the admin's own change. `rowWrites.guard.test.ts` keeps
 * the raw `update*` requests inside this file.
 */
import type { QueryClient } from '@tanstack/react-query';
import { updateAuthProvider, updateGroup, updateMappingRule, updateUser, type RowRef } from '../adminApi';
import { qk } from './keys';

type Patch<F extends (row: RowRef, patch: never) => unknown> = Parameters<F>[1];

function keepRow<T extends { id: number }>(qc: QueryClient, key: readonly unknown[], saved: T): void {
  qc.setQueryData<T[]>(key, (rows) => rows?.map((r) => (r.id === saved.id ? saved : r)));
}

export async function saveUser(qc: QueryClient, row: RowRef, patch: Patch<typeof updateUser>) {
  const saved = await updateUser(row, patch);
  // A rotation answers the new secret once: it never enters the cache.
  keepRow(qc, qk.users.list(), { ...saved, secret_access_key: undefined });
  return saved;
}

export async function saveGroup(qc: QueryClient, row: RowRef, patch: Patch<typeof updateGroup>) {
  const saved = await updateGroup(row, patch);
  keepRow(qc, qk.groups.list(), saved);
  return saved;
}

export async function saveAuthProvider(qc: QueryClient, row: RowRef, patch: Patch<typeof updateAuthProvider>) {
  const saved = await updateAuthProvider(row, patch);
  keepRow(qc, qk.authProviders.list(), saved);
  return saved;
}

export async function saveMappingRule(qc: QueryClient, row: RowRef, patch: Patch<typeof updateMappingRule>) {
  const saved = await updateMappingRule(row, patch);
  keepRow(qc, qk.groupMappingRules.list(), saved);
  return saved;
}
