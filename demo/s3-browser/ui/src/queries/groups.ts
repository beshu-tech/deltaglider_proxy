/**
 * IAM groups queries + mutations.
 *
 * Mirrors `queries/users.ts`: a `useGroups` read keyed by `qk.groups.list()`,
 * and per-record mutations that close the cache loop via
 * `queryClient.invalidateQueries`. Group membership changes (add/remove) and
 * any create/update/delete all invalidate the groups list; because group
 * membership affects a user's effective permissions, they also invalidate the
 * users list. Group state lives in the encrypted IAM DB, so these do not touch
 * `qk.config()`.
 *
 * Only hooks that a panel actually consumes are exported — knip blocks dead
 * exports.
 */
import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query';
import {
  getGroups,
  createGroup,
  type UpdateGroupRequest,
  type IamGroup,
} from '../adminApi';
import type { RowRef } from '../adminApi';
import type { IamPermission } from '../adminApi';
import type { Laned } from '../next/heldRow';
import { qk } from './keys';
import { holdRow, deleteRowRef, type DeleteRef, duplicateGroup, saveGroup } from './rowWrites';
import type { Cascade } from '../next/deleteCascade';
import { useInvalidateIamLists } from './users';

export function useGroups(opts?: { enabled?: boolean }) {
  return useQuery({
    queryKey: qk.groups.list(),
    queryFn: getGroups,
    enabled: opts?.enabled ?? true,
  });
}

interface CreateGroupVars {
  name: string;
  description?: string;
  permissions: IamPermission[];
  member_ids?: number[];
}

export function useCreateGroup() {
  const invalidate = useInvalidateIamLists();
  return useMutation<IamGroup, Error, CreateGroupVars>({
    mutationFn: (vars) => createGroup(vars),
    onSuccess: invalidate,
  });
}

interface UpdateGroupVars {
  /** The row as the form read it. */
  row: RowRef;
  patch: UpdateGroupRequest;
}

export function useUpdateGroup() {
  const qc = useQueryClient();
  const invalidate = useInvalidateIamLists();
  return useMutation<IamGroup, Error, UpdateGroupVars>({
    mutationFn: ({ row, patch }) => saveGroup(qc, holdRow(qc, 'group', row), patch),
    // Also after a refusal: a stale row must be read again.
    onSettled: invalidate,
  });
}

export function useDeleteGroup() {
  const qc = useQueryClient();
  const invalidate = useInvalidateIamLists();
  return useMutation<Cascade | null, Error, DeleteRef>({
    mutationFn: (row: DeleteRef) => deleteRowRef(qc, 'group', row),
    onSettled: invalidate,
  });
}

interface CloneGroupVars {
  /** The group the dialog holds: its version (and its members, when copied) go with the request. */
  group: Laned<IamGroup>;
  name: string;
  copyMembers: boolean;
}

export function useCloneGroup() {
  const qc = useQueryClient();
  const invalidate = useInvalidateIamLists();
  return useMutation<IamGroup, Error, CloneGroupVars>({
    mutationFn: ({ group, name, copyMembers }) => duplicateGroup(qc, group, name, copyMembers),
    onSettled: invalidate,
  });
}

