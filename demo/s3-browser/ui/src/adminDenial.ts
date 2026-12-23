// Why a Settings gate says "Access Denied": the account is no admin, or its admin rule holds for other addresses only. Pure.
import type { IamPermission } from './adminApi/users';
import { ADMIN_FAILURE } from './adminFailure';

export type DeniedReason = 'no-admin' | 'other-address';

/** True for an Allow rule on every resource with the "*" or the "admin" action (src/iam/permissions.rs `admin_shaped`). */
function adminShaped(p: IamPermission): boolean {
  return (p.effect ?? 'Allow').toLowerCase() !== 'deny' && p.actions.some((a) => a === '*' || a === 'admin') && p.resources.includes('*');
}

/** The reason of an account that is not an admin now: an admin rule with a condition may hold from other addresses. */
export function deniedReasonOf(permissions: readonly IamPermission[] | undefined): DeniedReason {
  return (permissions ?? []).some((p) => adminShaped(p) && p.conditions !== undefined && Object.keys(p.conditions).length > 0) ? 'other-address' : 'no-admin';
}

const FILE_BROWSER_STILL_WORKS = "The file browser still works with your account's permissions.";

/** The sentences of the denied gate, one per reason; the address sentence is the one that the admin pages show for the same account. */
export const DENIED_TEXT: Record<DeniedReason, string> = {
  'no-admin': `Your account has no admin rights, so Settings is not available to it. ${FILE_BROWSER_STILL_WORKS} To change settings, ask an administrator to grant your account the "admin" action.`,
  'other-address': `${ADMIN_FAILURE['other-address'].text} ${FILE_BROWSER_STILL_WORKS}`,
};
