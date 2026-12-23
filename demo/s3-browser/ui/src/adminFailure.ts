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

/** The admin things that a request can name by its path: a failed request about one of them knows what is gone. */
export type AdminEntity = 'user' | 'group' | 'backend' | 'bucket' | 'provider' | 'mapping rule' | 'session' | 'job' | 'event';

/** The path of each admin entity under `/api/admin/`; the first prefix that matches wins. */
const ENTITY_PATHS: ReadonlyArray<readonly [prefix: string, entity: AdminEntity]> = [
  ['users/', 'user'],
  ['groups/', 'group'],
  ['backends/', 'backend'],
  ['buckets/', 'bucket'],
  ['ext-auth/providers/', 'provider'],
  ['ext-auth/mappings/', 'mapping rule'],
  ['sessions/', 'session'],
  ['objects/jobs/', 'job'],
  ['jobs/', 'job'],
  ['event-outbox/', 'event'],
];

/** Pure: the entity that the URL of an admin request names (`…/api/admin/users/7` is a user), or undefined. */
export function adminEntityOf(url: string): AdminEntity | undefined {
  const at = url.indexOf('/api/admin/');
  if (at < 0) return undefined;
  const rest = url.slice(at + '/api/admin/'.length).split(/[?#]/, 1)[0];
  return ENTITY_PATHS.find(([prefix]) => rest.startsWith(prefix))?.[1];
}

/** The sentence of a missing target: "This user no longer exists." With no entity it says "item". */
export function goneText(entity?: AdminEntity): string {
  return entity ? `This ${entity} no longer exists.` : ADMIN_FAILURE.gone.text;
}

const GONE_SENTENCE = /^This (?:user|group|backend|bucket|provider|mapping rule|session|job|event|item) no longer exists\.$/;

/** Pure: a sentence of the table above (or a gone sentence): it is a whole sentence of its own, so a page keeps its final period. */
export function isAdminFailureSentence(text: string): boolean {
  return GONE_SENTENCE.test(text) || Object.values(ADMIN_FAILURE).some((f) => f.text === text);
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
