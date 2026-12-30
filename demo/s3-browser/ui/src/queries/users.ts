/**
 * IAM users queries + mutations.
 *
 * Pre-Query, every panel hand-rolled `useState<IamUser[]>`,
 * `useEffect(getUsers().then(...))`, and a `refresh()` callback that
 * had to be manually called from every mutation site. With Query, the
 * mutation closes the loop via `queryClient.invalidateQueries`.
 *
 * Only the hooks consumed by current call sites are exported — knip
 * blocks dead exports.
 */
import { useQuery, useMutation, useQueryClient } from '@tanstack/react-query';
import {
  getUsers,
  createUser,
  type IamUser,
  type CreateUserRequest,
  type UpdateUserRequest,
} from '../adminApi';
import type { RowRef } from '../adminApi';
import type { Laned } from '../next/heldRow';
import { qk } from './keys';
import { holdRow, deleteRowRef, type DeleteRef, duplicateUser, saveUser } from './rowWrites';
import type { Cascade } from '../next/deleteCascade';

export function useUsers(opts?: { enabled?: boolean }) {
  return useQuery({
    queryKey: qk.users.list(),
    queryFn: getUsers,
    enabled: opts?.enabled ?? true,
  });
}

function useInvalidateUsers() {
  const qc = useQueryClient();
  return () => {
    qc.invalidateQueries({ queryKey: qk.users.list() });
  };
}

/**
 * THE invalidation of an IAM write that reaches both lists (F63): the groups
 * list shows each group's member ids, a user delete removes the user from its
 * groups, a clone can copy memberships, and a group write changes the users'
 * inherited permissions. Users and groups mutations both use it. It ends when both lists are read again:
 * a press that waits for it never sends a version that its own change moved.
 */
export function useInvalidateIamLists() {
  const qc = useQueryClient();
  return () => Promise.all([qc.invalidateQueries({ queryKey: qk.users.list() }), qc.invalidateQueries({ queryKey: qk.groups.list() })]).then(() => undefined);
}

/** A result that can hold a secret key leaves the MutationCache as soon as its screen unmounts. */
const SECRET_RESULT = { gcTime: 0 } as const;

export function useCreateUser() {
  const invalidate = useInvalidateUsers();
  return useMutation<IamUser, Error, CreateUserRequest>({
    mutationFn: createUser,
    onSuccess: invalidate,
    ...SECRET_RESULT,
  });
}

interface UpdateUserVars {
  /** The row as the form read it. */
  row: RowRef;
  patch: UpdateUserRequest;
}

export function useUpdateUser() {
  const qc = useQueryClient();
  const invalidate = useInvalidateUsers();
  return useMutation<IamUser, Error, UpdateUserVars>({
    mutationFn: ({ row, patch }) => saveUser(qc, holdRow(qc, 'user', row), patch),
    // Also after a refusal: a stale row must be read again.
    onSettled: invalidate,
    ...SECRET_RESULT,
  });
}

export function useDeleteUser() {
  const qc = useQueryClient();
  const invalidate = useInvalidateIamLists();
  return useMutation<Cascade | null, Error, DeleteRef>({
    mutationFn: (row: DeleteRef) => deleteRowRef(qc, 'user', row),
    onSettled: invalidate,
  });
}

interface CloneUserVars {
  /** The user the dialog holds: its version and its groups go with the request. */
  user: Laned<IamUser>;
  name: string;
}

export function useCloneUser() {
  const qc = useQueryClient();
  const invalidate = useInvalidateIamLists();
  return useMutation<IamUser, Error, CloneUserVars>({
    mutationFn: ({ user, name }) => duplicateUser(qc, user, name),
    onSettled: invalidate,
    ...SECRET_RESULT,
  });
}
