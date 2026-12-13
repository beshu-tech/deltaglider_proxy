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
  updateUser,
  deleteUser,
  cloneUser,
  type IamUser,
  type CreateUserRequest,
  type UpdateUserRequest,
} from '../adminApi';
import { qk } from './keys';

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
 * inherited permissions. Users and groups mutations both use it.
 */
export function useInvalidateIamLists() {
  const qc = useQueryClient();
  return () => {
    qc.invalidateQueries({ queryKey: qk.users.list() });
    qc.invalidateQueries({ queryKey: qk.groups.list() });
  };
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
  id: number;
  patch: UpdateUserRequest;
}

export function useUpdateUser() {
  const invalidate = useInvalidateUsers();
  return useMutation<IamUser, Error, UpdateUserVars>({
    mutationFn: ({ id, patch }) => updateUser(id, patch),
    onSuccess: invalidate,
    ...SECRET_RESULT,
  });
}

export function useDeleteUser() {
  const invalidate = useInvalidateIamLists();
  return useMutation<void, Error, number>({
    mutationFn: deleteUser,
    onSuccess: invalidate,
  });
}

interface CloneUserVars {
  id: number;
  name?: string;
  copyGroupMemberships?: boolean;
}

export function useCloneUser() {
  const invalidate = useInvalidateIamLists();
  return useMutation<IamUser, Error, CloneUserVars>({
    mutationFn: ({ id, name, copyGroupMemberships }) =>
      cloneUser(id, { name, copy_group_memberships: copyGroupMemberships }),
    onSuccess: invalidate,
    ...SECRET_RESULT,
  });
}
