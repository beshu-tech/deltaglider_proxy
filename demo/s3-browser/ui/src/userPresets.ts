/**
 * The permission presets of a new user: the server's canned policies
 * (`GET /api/admin/policies`), or the same ladder when the server sends none.
 * The classic UserForm and the new New User dialog both read them here.
 */
import type { CannedPolicy } from './adminApi';

const allow = (actions: string[]) => [{ id: 0, effect: 'Allow', actions, resources: ['*'] }];

/** THE name of every action on every resource (the server's preset name, src/iam/mod.rs). */
export const FULL_ACCESS_PRESET = 'Full access (admin)';

/** The server's ladder (src/iam/mod.rs `canned_policies`), for when it is not reachable. */
const FALLBACK_PRESETS: CannedPolicy[] = [
  { name: 'Read only', description: '', permissions: allow(['read', 'list']) },
  { name: 'Read/Write (no delete)', description: '', permissions: allow(['read', 'write', 'list']) },
  { name: 'Read/Write/Delete', description: '', permissions: allow(['read', 'write', 'delete', 'list']) },
  { name: FULL_ACCESS_PRESET, description: '', permissions: allow(['*']) },
];

/** The presets to offer: the server's, else the fallback. Pure. */
export function userPresets(canned: CannedPolicy[] | undefined): CannedPolicy[] {
  return canned && canned.length > 0 ? canned : FALLBACK_PRESETS;
}

/** The preset a new user starts with: least privilege, read and list everywhere. */
export const DEFAULT_PRESET = 'Read only';
