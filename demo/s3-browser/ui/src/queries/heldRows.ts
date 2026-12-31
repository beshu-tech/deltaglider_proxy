/**
 * The rows a sync merge kept aside: one read, and Restore / Discard.
 *
 * A restore writes a group, a membership or a mapping rule, so it also
 * refreshes those lists.
 */
import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query';
import { discardHeldRow, getHeldRows, restoreHeldRow } from '../adminApi';
import { qk } from './keys';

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
