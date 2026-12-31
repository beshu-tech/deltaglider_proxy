/**
 * The rows a sync merge kept aside: one read, and Restore / Discard.
 *
 * A restore writes a group, a membership or a mapping rule, so it also
 * refreshes those lists.
 */
import { useMutation, useQuery, useQueryClient, type QueryClient } from '@tanstack/react-query';
import { discardHeldRow, getHeldRows, restoreHeldRow } from '../adminApi';
import { qk } from './keys';

const IAM_LIST_ROOTS: ReadonlySet<unknown> = new Set([qk.users.list()[0], qk.groups.list()[0], qk.authProviders.list()[0], qk.groupMappingRules.list()[0]]);

/** The one rule: a write that moves an IAM list can change `blocked_by`, so the held list is read again. */
export function linkHeldRowsToIamLists(qc: QueryClient): () => void {
  return qc.getQueryCache().subscribe((event) => {
    if (event.type !== 'updated' || event.action.type !== 'invalidate') return;
    if (IAM_LIST_ROOTS.has(event.query.queryKey[0])) void qc.invalidateQueries({ queryKey: qk.heldRows.list() });
  });
}

export function useHeldRows(opts?: { enabled?: boolean }) {
  return useQuery({
    queryKey: qk.heldRows.list(),
    queryFn: getHeldRows,
    enabled: opts?.enabled ?? true,
  });
}

export function useRestoreHeldRow() {
  const qc = useQueryClient();
  return useMutation<void, Error, string>({
    mutationFn: restoreHeldRow,
    // Also after a refusal: another admin may have acted on the row.
    onSettled: () => {
      for (const key of [qk.heldRows.list(), qk.groups.list(), qk.users.list(), qk.groupMappingRules.list()]) {
        void qc.invalidateQueries({ queryKey: key });
      }
    },
  });
}

export function useDiscardHeldRow() {
  const qc = useQueryClient();
  return useMutation<void, Error, string>({
    mutationFn: discardHeldRow,
    onSettled: () => void qc.invalidateQueries({ queryKey: qk.heldRows.list() }),
  });
}
