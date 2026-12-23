import { whoami } from './adminApi/whoami';
import type { AdminFailureKind } from './adminFailure';

/** Why the admin session is over. */
export type SessionEnd = Extract<AdminFailureKind, 'ended' | 'not-admin' | 'disabled'>;

/**
 * Ask the server why an admin request met the end of the session: no live
 * session = ended (sign in again); a live session of a disabled account =
 * disabled; of a user without the role = not-admin. A failed probe says "ended".
 */
export async function sessionEndKind(): Promise<SessionEnd> {
  const info = await whoami();
  if (info.version === undefined || !info.user) return 'ended';
  if (info.user.enabled === false) return 'disabled';
  return info.user.is_admin ? 'ended' : 'not-admin';
}
