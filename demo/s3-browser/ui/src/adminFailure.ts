/**
 * THE mapping from the kind of an admin failure to its sentence and its action,
 * for both interfaces. A failure whose cause is the state of the account or of
 * the target (gone, ended, demoted, disabled) never shows the server's generic
 * text. Pure: no React, no fetch.
 */

export type AdminFailureKind = 'gone' | 'ended' | 'not-admin' | 'disabled' | 'other-address';

/** What the page does besides the sentence: read the list again so the item leaves it, ask for a new sign-in, or leave the admin pages. */
export type AdminFailureAction = 'refresh-list' | 'sign-in' | 'leave-admin' | 'stay';

export const ADMIN_FAILURE: Record<AdminFailureKind, { text: string; action: AdminFailureAction }> = {
  gone: { text: 'This item no longer exists.', action: 'refresh-list' },
  ended: { text: 'Your session ended. Sign in again.', action: 'sign-in' },
  'not-admin': { text: 'You are no longer an administrator.', action: 'leave-admin' },
  disabled: { text: 'Your account is disabled. Ask an administrator to enable it.', action: 'leave-admin' },
  'other-address': { text: 'Your account can use the admin pages only from other network addresses.', action: 'stay' },
};

/** The sentence of a missing target that the page can name: "This user no longer exists." */
export function goneText(subject: string): string {
  return `This ${subject} no longer exists.`;
}

/** Error codes of a 403 from a live session that is not (or no longer) an enabled administrator. */
const NOT_ADMIN_CODES: ReadonlySet<string> = new Set(['admin_session_required', 'not_admin']);

/** True for the 403 codes of a session without the administrator role. */
function isNotAdminCode(code: string | undefined): boolean {
  return code !== undefined && NOT_ADMIN_CODES.has(code);
}

/** Pure: the 403 of an account that was an administrator and no longer is. A browser-only session (`admin_session_required`) never was one, and asks for admin pages on its own. */
export function isAccountLost(f: { status?: number; code?: string }): boolean {
  return f.status === 403 && f.code === 'not_admin';
}

/** The server text of a missing item that says nothing the sentence does not ("not found"). */
const GENERIC_GONE = /^(not found|requested resource was not found)\.?$/i;

/** Pure: the kind of a failed admin request, from its status, code and text; null when none of these. */
export function adminFailureKind(f: { status?: number; code?: string; detail?: string }): AdminFailureKind | null {
  if (f.status === 401) return 'ended';
  if (f.status === 403 && isNotAdminCode(f.code)) return 'not-admin';
  if (f.status === 403 && f.code === 'admin_address_not_allowed') return 'other-address';
  if (f.status === 404 && (!f.code || f.code === 'not_found') && (!f.detail || GENERIC_GONE.test(f.detail))) return 'gone';
  return null;
}

/** True when the failure says the target no longer exists: the page then reads its list again (`ADMIN_FAILURE.gone.action`). */
export function isGone(err: { status?: number; code?: string; detail?: string } | unknown): boolean {
  return typeof err === 'object' && err !== null && adminFailureKind(err as { status?: number }) === 'gone';
}
