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

/** The wire names of the admin things that another admin can delete (`entity` of an admin 404; `src/admin_entity.rs`). */
export const ADMIN_ENTITY_NOUN = {
  user: 'user',
  group: 'group',
  provider: 'provider',
  mapping_rule: 'mapping rule',
  external_identity: 'external identity',
  session: 'session',
  backend: 'backend',
  bucket: 'bucket',
  job: 'job',
  rule: 'rule',
  event: 'event',
  destination: 'event destination',
  held_row: 'change',
} as const;

export type AdminEntity = keyof typeof ADMIN_ENTITY_NOUN;

/** Pure: the entity of an `entity` field of an error body, or undefined for any other value. */
export function adminEntityFrom(value: unknown): AdminEntity | undefined {
  return typeof value === 'string' && Object.prototype.hasOwnProperty.call(ADMIN_ENTITY_NOUN, value) ? (value as AdminEntity) : undefined;
}

/** The sentence of a missing target: "This user no longer exists." With no entity it says "item". */
export function goneText(entity?: AdminEntity): string {
  return entity ? `This ${ADMIN_ENTITY_NOUN[entity]} no longer exists.` : ADMIN_FAILURE.gone.text;
}

const GONE_SENTENCE = new RegExp(`^This (?:${[...Object.values(ADMIN_ENTITY_NOUN), 'item'].join('|')}) no longer exists\\.$`);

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

/** The S3 code of a bucket that is gone: the S3 wire has no `entity`, the code says it. */
const NO_SUCH_BUCKET = 'NoSuchBucket';

/** Pure: the missing item that a failed request names: the `entity` of an admin 404, or the bucket of an S3 `NoSuchBucket`. */
export function goneEntityOf(f: { status?: number; code?: string; entity?: AdminEntity }): AdminEntity | undefined {
  if (f.status === 404 && f.code === 'not_found') return f.entity;
  if (f.status === 404 && f.code === NO_SUCH_BUCKET) return 'bucket';
  return undefined;
}

/** Pure: the kind of a failed admin request, from its status, code and entity; null when none of these. */
export function adminFailureKind(f: { status?: number; code?: string; entity?: AdminEntity }): AdminFailureKind | null {
  if (f.status === 401) return 'ended';
  if (f.status === 403 && isNotAdminCode(f.code)) return 'not-admin';
  if (f.status === 403 && f.code === 'admin_address_not_allowed') return 'other-address';
  if (goneEntityOf(f)) return 'gone';
  return null;
}

/** True when the failure says the target no longer exists: the page then reads its list again (`ADMIN_FAILURE.gone.action`). */
export function isGone(err: unknown): boolean {
  return typeof err === 'object' && err !== null && adminFailureKind(err as { status?: number }) === 'gone';
}

/** True when a rule action meets state that changed elsewhere: the target is gone, or the server answers 409 (a run that does not run, a rule that cannot take the action). */
export function isStateChanged(err: unknown): boolean {
  return isGone(err) || (typeof err === 'object' && err !== null && (err as { status?: number }).status === 409);
}

/** True when the failure says that this kind of item is gone (a group that is gone is not a gone user). */
export function isGoneEntity(err: unknown, entity: AdminEntity): boolean {
  return isGone(err) && goneEntityOf(err as { status?: number; code?: string; entity?: AdminEntity }) === entity;
}
