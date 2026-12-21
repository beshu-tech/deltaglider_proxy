import type { WhoamiResponse } from './adminApi/whoami';

/** Pure: the access key id of the IAM user that this session signs in as (the server's `caller_user_id`), or null (bootstrap, open access, no session). */
export function signedInKeyOf(who: WhoamiResponse | null | undefined): string | null {
  if (!who?.user || who.auth_method === 'bootstrap' || who.auth_method === 'open') return null;
  return who.user.access_key_id || null;
}

/** Pure: whether the user is the one that this session signs in as. The server refuses to disable or delete it (409 own_identity). */
export function isSignedInUser(signedInKey: string | null, user: { access_key_id: string }): boolean {
  return signedInKey !== null && signedInKey === user.access_key_id;
}

/** The reason that shows on a disabled control, per action: the same words in both interfaces. */
export const OWN_USER_REASON = {
  disable: 'You are signed in as this user, so you cannot disable it',
  delete: 'You are signed in as this user, so you cannot delete it',
} as const;
