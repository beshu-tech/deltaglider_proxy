/**
 * Group-mapping-rule queries + mutations.
 *
 * Mirrors `queries/users.ts`: a `useGroupMappingRules` read keyed by
 * `qk.groupMappingRules.list()`, and per-record mutations that invalidate that
 * key on success. Mapping rules live in the encrypted IAM DB, so these do NOT
 * invalidate `qk.config()`.
 *
 * Only hooks consumed by a panel are exported — knip blocks dead exports.
 */
import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query';
import { getMappingRules, type CreateMappingRuleRequest, type MappingRule } from '../adminApi';
import type { RowRef } from '../adminApi';
import { qk } from './keys';
import { addMappingRule, holdRow, deleteRowRef, saveMappingRule, TAKES_NOTHING } from './rowWrites';

export function useGroupMappingRules(opts?: { enabled?: boolean }) {
  return useQuery({
    queryKey: qk.groupMappingRules.list(),
    queryFn: getMappingRules,
    enabled: opts?.enabled ?? true,
  });
}

function useInvalidateMappingRules() {
  const qc = useQueryClient();
  return () => {
    qc.invalidateQueries({ queryKey: qk.groupMappingRules.list() });
  };
}

type CreateMappingRuleVars = CreateMappingRuleRequest;

export function useCreateMappingRule() {
  const qc = useQueryClient();
  const invalidate = useInvalidateMappingRules();
  return useMutation<MappingRule, Error, CreateMappingRuleVars>({
    mutationFn: (vars) => addMappingRule(qc, vars),
    onSuccess: invalidate,
  });
}

interface UpdateMappingRuleVars {
  /** The row as the form read it. */
  row: RowRef;
  patch: Parameters<typeof saveMappingRule>[2];
}

export function useUpdateMappingRule() {
  const qc = useQueryClient();
  const invalidate = useInvalidateMappingRules();
  return useMutation<MappingRule, Error, UpdateMappingRuleVars>({
    mutationFn: ({ row, patch }) => saveMappingRule(qc, holdRow(qc, 'rule', row), patch),
    // Also after a refusal: a stale row must be read again.
    onSettled: invalidate,
  });
}

export function useDeleteMappingRule() {
  const qc = useQueryClient();
  const invalidate = useInvalidateMappingRules();
  return useMutation<void, Error, RowRef>({
    mutationFn: async (row: RowRef) => void (await deleteRowRef(qc, 'rule', { ...row, confirmed: TAKES_NOTHING })),
    onSettled: invalidate,
  });
}
