// === IAM User Management ===
import { withStorageConfirm } from '../confirmBroker';
import { adminJson, adminRequest, confirmHeaderMap } from './core';
import { ifMatch, type RowRef, type UserDependants } from './rowVersion';

export interface IamPermission {
  id: number;
  effect?: string; // "Allow" or "Deny", defaults to "Allow"
  actions: string[];
  resources: string[];
  conditions?: Record<string, Record<string, string | string[]>>;
}

export interface IamUser {
  id: number;
  name: string;
  access_key_id: string;
  secret_access_key?: string;
  enabled: boolean;
  created_at: string;
  permissions: IamPermission[];
  /** Group IDs this user belongs to. Populated by the server on every
   *  `/users` fetch. Used by the list panel to distinguish a user with
   *  no direct policies but inherited permissions from a truly-no-access
   *  user (UX-5). */
  group_ids?: number[];
  /** Groups that mapping rules give (read-only): they follow the rules, not an admin edit. */
  mapped_group_ids?: number[];
  auth_source?: string; // "local" or "external"
  /** Moves with every change of the row; a write sends it back (see RowRef). */
  version: string;
  /** The stored secret cannot sign (for example a restore of an env-sourced
   *  key): the user stays disabled until an admin sets a new secret. */
  needs_new_secret?: boolean;
}

export interface CreateUserRequest {
  name: string;
  access_key_id?: string;
  secret_access_key?: string;
  enabled?: boolean;
  permissions: IamPermission[];
}

/**
 * One edit of a user, in ONE request. `access_key_id` / `secret_access_key`
 * rotate the keys in the same transaction (a refusal of any part applies
 * none); the answer then carries the new secret, shown once. A secret that
 * is not given is generated.
 */
export interface UpdateUserRequest {
  name?: string;
  enabled?: boolean;
  permissions?: IamPermission[];
  access_key_id?: string;
  secret_access_key?: string;
}

export async function getUsers(): Promise<IamUser[]> {
  return adminJson('/api/admin/users');
}

export async function createUser(req: CreateUserRequest): Promise<IamUser> {
  return adminJson('/api/admin/users', { method: 'POST', body: req });
}

/** Copy the user the page shows; `groups` are its groups with the versions the page shows, and the copy joins them. */
export async function cloneUser(row: RowRef, req: { name?: string; groups?: RowRef[] } = {}): Promise<IamUser> {
  return adminJson(`/api/admin/users/${row.id}/clone`, { method: 'POST', body: req, headers: ifMatch(row) });
}

export async function updateUser(row: RowRef, req: UpdateUserRequest): Promise<IamUser> {
  return adminJson(`/api/admin/users/${row.id}`, { method: 'PUT', body: req, headers: ifMatch(row) });
}

/** Enable or disable many users in ONE request, each with the version the page shows; the answer names the rows that changed and their new versions. A refusal (a stale row too) applies none. */
export async function setUsersEnabled(rows: readonly RowRef[], enabled: boolean): Promise<{ changed: number[]; users: RowRef[] }> {
  return adminJson('/api/admin/users', { method: 'PATCH', body: { users: rows.map(({ id, version }) => ({ id, version })), enabled } });
}

/** A delete of the last user can give keyless requests access: the server asks, and the tick dialog answers. `named` lists its groups and sign-in links as the page shows them. */
export async function deleteUser(row: RowRef, named: UserDependants): Promise<void> {
  await withStorageConfirm((c) => adminRequest(`/api/admin/users/${row.id}`, { method: 'DELETE', body: named, headers: { ...ifMatch(row), ...confirmHeaderMap(c) }, context: `Delete user ${row.id}` }));
}
