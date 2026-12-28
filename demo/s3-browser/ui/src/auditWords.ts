/** Audit entries in words an operator reads: the one source of both audit tables (classic and new). */

export const NOT_SIGNED_IN = 'Not signed in';

/** The user of an entry. An entry with no user came from a request with no identity. */
export const auditUser = (e: { user: string }): string => e.user || NOT_SIGNED_IN;

/** Refusal reasons the proxy writes as the target of `login_failed` and `replay_rejected` (src/api/auth.rs). */
const REASONS: Readonly<Record<string, string>> = {
  missing_header: 'No credentials sent',
  invalid_presigned: 'Invalid presigned link',
  expired_presigned: 'Presigned link expired',
  invalid_access_key: 'Unknown access key',
  user_disabled: 'User is disabled',
  signature_rejected: 'Wrong signature',
  replay: 'Request sent twice',
};
const REASON_ACTIONS: ReadonlySet<string> = new Set(['login_failed', 'replay_rejected']);

/** The target of a refusal as words, with the raw reason; null when the target is no reason (an access key, "bootstrap"). */
export function auditTargetWords(e: { action: string; target: string }): { text: string; raw: string } | null {
  const text = REASON_ACTIONS.has(e.action) ? REASONS[e.target] : undefined;
  return text ? { text, raw: e.target } : null;
}

/** Which class of entry to show: `record` (admin and job actions), `traffic` (S3 events and actions without an admin session) or both. */
export type AuditKind = 'all' | 'record' | 'traffic';
export const AUDIT_KINDS: Array<{ value: AuditKind; label: string }> = [
  { value: 'all', label: 'All' },
  { value: 'record', label: 'Records' },
  { value: 'traffic', label: 'Traffic' },
];

/** The entries of one class, the one rule of both audit lists. */
export const inKind = <T extends { class: 'record' | 'traffic' }>(entries: T[], kind: AuditKind): T[] => (kind === 'all' ? entries : entries.filter((e) => e.class === kind));
