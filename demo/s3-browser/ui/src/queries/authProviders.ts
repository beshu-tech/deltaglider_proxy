/**
 * External-auth (OAuth/OIDC) provider queries + mutations.
 *
 * Mirrors `queries/users.ts`: a `useAuthProviders` read keyed by
 * `qk.authProviders.list()`, and per-record mutations that invalidate that key
 * on success. Providers live in the encrypted IAM DB (not YAML in `gui` mode),
 * so these mutations do NOT invalidate `qk.config()`.
 *
 * Only hooks consumed by a panel are exported — knip blocks dead exports.
 */
import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query';
import {
  getAuthProviders,
  createAuthProvider,
  type AuthProvider,
} from '../adminApi';
import type { RowRef } from '../adminApi';
import { qk } from './keys';
import { holdRow, deleteRowRef, type DeleteRef, saveAuthProvider } from './rowWrites';
import type { Cascade } from '../next/deleteCascade';

export function useAuthProviders(opts?: { enabled?: boolean }) {
  return useQuery({
    queryKey: qk.authProviders.list(),
    queryFn: getAuthProviders,
    enabled: opts?.enabled ?? true,
  });
}

function useInvalidateAuthProviders() {
  const qc = useQueryClient();
  return () => {
    qc.invalidateQueries({ queryKey: qk.authProviders.list() });
  };
}

type CreateAuthProviderVars = Parameters<typeof createAuthProvider>[0];

export function useCreateAuthProvider() {
  const invalidate = useInvalidateAuthProviders();
  return useMutation<AuthProvider, Error, CreateAuthProviderVars>({
    mutationFn: (vars) => createAuthProvider(vars),
    onSuccess: invalidate,
  });
}

interface UpdateAuthProviderVars {
  /** The row as the form read it. */
  row: RowRef;
  patch: Parameters<typeof saveAuthProvider>[2];
}

export function useUpdateAuthProvider() {
  const qc = useQueryClient();
  const invalidate = useInvalidateAuthProviders();
  return useMutation<AuthProvider, Error, UpdateAuthProviderVars>({
    mutationFn: ({ row, patch }) => saveAuthProvider(qc, holdRow(qc, 'provider', row), patch),
    // Also after a refusal: a stale row must be read again. An issuer edit can move links.
    onSettled: () => {
      invalidate();
      qc.invalidateQueries({ queryKey: qk.externalIdentities.list() });
    },
  });
}

export function useDeleteAuthProvider() {
  const qc = useQueryClient();
  const invalidate = useInvalidateAuthProviders();
  return useMutation<Cascade | null, Error, DeleteRef>({
    mutationFn: (row: DeleteRef) => deleteRowRef(qc, 'provider', row),
    // Also after a refusal (the provider may be gone): its mapping rules and linked identities go with it.
    onSettled: () => {
      invalidate();
      qc.invalidateQueries({ queryKey: qk.groupMappingRules.list() });
      qc.invalidateQueries({ queryKey: qk.externalIdentities.list() });
    },
  });
}
