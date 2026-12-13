// Effective access (#213): the request line of an action, and the proxy's answer in words. No IAM logic here.
import type { IamPermission } from '../adminApi';

export type AccessAction = 'read' | 'write' | 'delete' | 'list';

export const ACCESS_ACTIONS: Array<{ value: AccessAction; label: string }> = [
  { value: 'read', label: 'Read an object' },
  { value: 'write', label: 'Write an object' },
  { value: 'delete', label: 'Delete an object' },
  { value: 'list', label: 'List objects' },
];

export interface AccessQuestion {
  action: AccessAction;
  bucket: string;
  /** The key of an object action; the prefix of a list. */
  key: string;
  ip: string;
}

/** The body of `POST /config/trace` for one user. */
export interface AccessRequest {
  method: string;
  path: string;
  query?: string;
  source_ip?: string;
  user_id: number;
}

export type RuleSource = { kind: 'own' } | { kind: 'group'; id: number; name: string };

/** The `iam` section of the trace answer. */
export interface IamTrace {
  user: string;
  allowed: boolean;
  stage: 'admission' | 'identity' | 'policy';
  reason: string;
  action: string | null;
  list_scope: 'unrestricted' | 'filtered' | null;
  rules: Array<IamPermission & { source: RuleSource }>;
}

const METHOD: Record<AccessAction, string> = { read: 'GET', write: 'PUT', delete: 'DELETE', list: 'GET' };

/** The request line of the question, or null while it misses a bucket or (for an object action) a key. */
export function accessRequest(userId: number, q: AccessQuestion): AccessRequest | null {
  const bucket = q.bucket.trim();
  if (!bucket || (q.action !== 'list' && !q.key)) return null;
  const at = `/${encodeURIComponent(bucket)}`;
  const req: AccessRequest =
    q.action === 'list'
      ? { method: 'GET', path: at, query: `list-type=2&prefix=${encodeURIComponent(q.key)}`, user_id: userId }
      : { method: METHOD[q.action], path: `${at}/${q.key.split('/').map(encodeURIComponent).join('/')}`, user_id: userId };
  if (q.ip.trim()) req.source_ip = q.ip.trim();
  return req;
}

const REASONS: Record<string, string> = {
  allow_matched: 'A rule allows it, and no rule denies it',
  explicit_deny: 'A deny rule matches; a deny wins over an allow',
  no_allow: 'No rule allows it',
  list_allow_narrow: 'The list shows only the keys the user may read',
  list_bucket_visible: 'The list shows only the keys the user may read',
  list_buckets_filtered: 'The list shows only the buckets the user has a rule on',
  batch_delete_admitted: 'Each key of the delete is checked on its own',
  invalid_path: 'The proxy cannot read this path',
};

/** The answer in words: the title of the verdict and why. */
export function accessVerdict(t: IamTrace): { allowed: boolean; title: string; text: string } {
  const title = t.allowed ? 'Allowed' : 'Denied';
  if (t.stage === 'admission') return { allowed: t.allowed, title, text: `The request rule ${t.reason} refuses it before the user’s rules are checked` };
  if (t.stage === 'identity') return { allowed: t.allowed, title, text: 'The user is disabled: every request is denied' };
  if (t.reason === 'allow_matched' && t.list_scope === 'unrestricted') return { allowed: t.allowed, title, text: 'A rule allows it, and the list shows every key' };
  return { allowed: t.allowed, title, text: REASONS[t.reason] ?? `Reason: ${t.reason}` };
}

/** Where a deciding rule comes from. */
export function ruleSourceText(source: RuleSource): string {
  return source.kind === 'own' ? 'Own rule' : `From the group ${source.name}`;
}
