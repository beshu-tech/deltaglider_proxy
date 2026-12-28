// Pure logic of Settings › Credentials & Mode on the new interface: the access-section patches and the words of each change. No React, no I/O.
import type { IamMode } from '../adminApi';
import { quantity as plural } from '../utils';

export type AuthMode = 'auto' | 'none';

/** The access section as the GET answers it (secrets redacted); only what this page reads. */
export interface AccessBody {
  iam_mode?: IamMode;
  authentication?: string | null;
  iam_users?: unknown[];
  iam_groups?: unknown[];
}

/** What the page needs from the access section; the section body itself is not kept. */
export interface AccessFacts {
  iamMode: IamMode;
  authMode: AuthMode;
  /** The YAML declares users or groups: the server refuses a switch to declarative without them. */
  declaresIam: boolean;
}

export function accessFacts(body: AccessBody): AccessFacts {
  const some = (v: unknown) => Array.isArray(v) && v.length > 0;
  return {
    iamMode: body.iam_mode === 'declarative' ? 'declarative' : 'gui',
    authMode: typeof body.authentication === 'string' && body.authentication.trim().toLowerCase() === 'none' ? 'none' : 'auto',
    declaresIam: some(body.iam_users) || some(body.iam_groups),
  };
}

export const IAM_MODE_LABEL: Record<IamMode, string> = { gui: 'GUI-managed', declarative: 'Declarative (YAML)' };
export const AUTH_MODE_LABEL: Record<AuthMode, string> = { auto: 'Auto-detect', none: 'Open access' };

/** The options of Change IAM Mode; declarative is off while the YAML declares nobody. */
export function iamModeOptions(declaresIam: boolean, current: IamMode) {
  const blocked = !declaresIam && current !== 'declarative';
  return [
    { value: 'gui' as const, label: 'GUI-managed', subtitle: 'You manage users on the Users page. The YAML configuration holds no users' },
    {
      value: 'declarative' as const,
      label: 'Declarative (YAML)',
      subtitle: blocked
        ? 'Not available: the YAML configuration declares no users or groups, and a switch would empty the user database. Add them under access.iam_users or access.iam_groups first'
        : 'The YAML configuration lists the users, and each apply makes the user database match it',
      isDisabled: blocked,
    },
  ];
}

/** The merge patch of an IAM mode change. */
export function iamModePatch(mode: IamMode): { iam_mode: IamMode } {
  return { iam_mode: mode };
}

/** Who signs this session: the admin password (no user) or a user. Null: not known. */
export type SignedInAs = { kind: 'admin' } | { kind: 'user'; name: string } | null;

/** What a switch of IAM mode does, for the confirmation step. The reconciler also deletes unlisted users of external sign-ins. */
export function iamModeEffect(to: IamMode, me: SignedInAs): string {
  if (to === 'gui') return 'The Users, Groups and External Authentication pages become editable. The user database stays as it is, and the YAML lists of users and groups are no longer applied';
  const own =
    me === null
      ? ['If you signed in as an IAM user or with an external account and it does not list your user, that user is deleted too']
      : me.kind === 'user'
        ? [`If it does not list ${me.name}, the user you signed in as, that user is deleted too`]
        : [];
  return [
    'The YAML configuration becomes the source of users, groups, providers and mapping rules. Each apply makes the user database match it: users, groups, providers and mapping rules that it does not list are deleted',
    ...own,
    'The Users, Groups and External Authentication pages turn read-only',
  ].join('. ');
}

export const AUTH_MODE_OPTIONS = [
  { value: 'auto' as const, label: 'Auto-detect', subtitle: 'Signing is required when IAM users or bootstrap credentials exist' },
  { value: 'none' as const, label: 'Open access', subtitle: 'No request is checked. For development only' },
];

/** The merge patch of an authentication mode change: null removes the key, which is auto-detect (absent would keep the old value). */
export function authModePatch(mode: AuthMode): { authentication: 'none' | null } {
  return { authentication: mode === 'none' ? 'none' : null };
}

/** What decides S3 signing on the server: IAM users, else the bootstrap pair, else open access, else every request is refused. */
export interface S3Facts {
  /** The bootstrap access key ID; null: no pair. */
  pair: string | null;
  authMode: AuthMode;
  iamUsers: Array<{ name: string; access_key_id: string }>;
}

const credentialed = (s: S3Facts) => s.iamUsers.length > 0 || s.pair !== null;
const OPEN = 'Anyone who can reach the proxy can read, write and delete every object, and create and delete buckets';

/** The Signing row: the server's rule (empty_iam_outcome; IAM users win over the pair). */
export function signingState(s: S3Facts): { value: string; tone: 'ok' | 'warn' | 'bad'; below: string } {
  const n = s.iamUsers.length;
  if (n > 0) {
    const below = `${plural(n, 'IAM user')} ${n === 1 ? 'exists' : 'exist'}, so every S3 request must be signed with the key of an IAM user`;
    const [name] = carriers(s, s.pair);
    const pair = name !== undefined ? `The bootstrap key ID ${s.pair} belongs to the IAM user ${name}, so it signs as that user` : 'The bootstrap credentials sign nothing while IAM users exist';
    return { value: 'Required', tone: 'ok', below: s.pair ? `${below}. ${pair}` : below };
  }
  if (s.pair) return { value: 'Required', tone: 'ok', below: 'Every S3 request must be signed with the bootstrap credentials' };
  if (s.authMode === 'none') return { value: 'Off', tone: 'warn', below: OPEN };
  return { value: 'Every request refused', tone: 'bad', below: 'No IAM user and no bootstrap credentials exist, so the proxy refuses every S3 request' };
}

export function authModeEffect(to: AuthMode, s: S3Facts): string {
  if (to === 'none') {
    return credentialed(s)
      ? `Nothing changes now: signing stays required while IAM users or bootstrap credentials exist. When the last IAM user and the bootstrap credentials are gone, the proxy checks no S3 request. ${OPEN}`
      : 'The proxy checks no S3 request. Anyone who can reach it can read, write and delete every object, and create and delete buckets';
  }
  return credentialed(s)
    ? 'Nothing changes now: signing stays required while IAM users or bootstrap credentials exist. When the last of them is gone, the proxy refuses every S3 request instead of opening to everyone'
    : 'The proxy refuses every S3 request until an IAM user or bootstrap credentials exist';
}

/** The toast after a mode change: open access is in effect only with no credential. */
export function authModeDoneTitle(to: AuthMode, s: S3Facts): string {
  if (to === 'auto') return 'Auto-detect on';
  return credentialed(s) ? 'Open access set. Signing stays required while credentials exist' : 'Open access on';
}

/** The IAM users that carry this key ID (legacy-admin, copied from the pair when the first IAM user was made). */
function carriers(s: S3Facts, key: string | null): string[] {
  return key === null ? [] : s.iamUsers.filter((u) => u.access_key_id === key).map((u) => u.name);
}

/** With IAM users the pair signs only as the IAM user that carries its key ID (the server's `accepts_credentials`; a key ID is unique). */
function pairWithUsers(s: S3Facts, change: boolean): string[] {
  const [name] = carriers(s, s.pair);
  if (name === undefined) return [`The bootstrap credentials sign nothing while IAM users exist, so ${change ? 'this changes no S3 client now' : 'no S3 client changes now'}`];
  const head = `The bootstrap key ID ${s.pair} belongs to the IAM user ${name}, so ${change ? 'this changes no S3 client now' : 'no S3 client changes now'}`;
  return [change ? `${head}. This change does not update that user: it keeps signing until someone deletes it or rotates its key on the Users page` : `${head}. The user keeps signing until someone deletes it or rotates its key on the Users page`];
}

export interface BootstrapForm {
  accessKeyId: string;
  secret: string;
}

/** The field errors of Change Credentials; `running` is the key ID in use (null: none). A new key ID needs its secret. */
export function bootstrapErrors(form: BootstrapForm, running: string | null): Partial<Record<keyof BootstrapForm, string>> {
  const out: Partial<Record<keyof BootstrapForm, string>> = {};
  const key = form.accessKeyId.trim();
  if (key === '') out.accessKeyId = 'Enter an access key ID';
  else if (/\s/.test(key)) out.accessKeyId = 'An access key ID has no spaces';
  if (form.secret === '' && key !== '' && key !== running) out.secret = 'Enter the secret access key of this access key ID';
  return out;
}

/** The merge patch: a field that does not change stays out of it (absent keeps). Null: nothing changes. */
export function bootstrapPatch(form: BootstrapForm, running: string | null): { access_key_id?: string; secret_access_key?: string } | null {
  const key = form.accessKeyId.trim();
  const out: { access_key_id?: string; secret_access_key?: string } = {};
  if (key !== '' && key !== running) out.access_key_id = key;
  if (form.secret !== '') out.secret_access_key = form.secret;
  return Object.keys(out).length > 0 ? out : null;
}

/** What the new pair does to S3 clients, for the confirmation step. The pair signs only while no IAM user exists. */
export function bootstrapEffect(form: BootstrapForm, s: S3Facts): string {
  const key = form.accessKeyId.trim();
  const running = s.pair;
  if (s.iamUsers.length > 0) {
    return [...pairWithUsers(s, true), 'The new pair signs only when no IAM user is left'].join('. ');
  }
  if (running === null) return `S3 clients can sign with ${key} and its secret from now on`;
  if (key !== running) return `S3 clients that sign with ${running} are refused after the change. They must sign with ${key} and its new secret`;
  return `S3 clients that sign with ${running} and the old secret are refused after the change`;
}

export function removeBootstrapText(s: S3Facts): string {
  const keep = 'The admin password does not change';
  if (s.iamUsers.length > 0) {
    return [
      ...pairWithUsers(s, false),
      ...(s.authMode === 'none' ? [`Open access is set: when the last IAM user is deleted, ${OPEN.charAt(0).toLowerCase()}${OPEN.slice(1)}`] : []),
      keep,
    ].join('. ');
  }
  if (s.authMode === 'none') return `Open access is set and no IAM user exists, so after this the proxy checks no S3 request. Anyone who can reach it can read, write and delete every object, and create and delete buckets. ${keep}`;
  return `No IAM user exists, so after this the proxy refuses every S3 request until you add an IAM user or set bootstrap credentials again. ${keep}`;
}

/** The server's rule (validate_password): 12 to 128 bytes. */
export function passwordErrors(current: string, next: string): { current?: string; next?: string } {
  const out: { current?: string; next?: string } = {};
  if (current === '') out.current = 'Enter the current password';
  const bytes = new TextEncoder().encode(next).length;
  if (next === '') out.next = 'Enter a new password';
  else if (bytes < 12) out.next = 'Use at least 12 characters';
  else if (bytes > 128) out.next = 'Use 128 characters or fewer';
  return out;
}

/** The server ends the other password sessions of this instance and keeps the caller's; the session store is per instance. */
export function passwordEffect(multiInstance: boolean): string {
  const base = 'Every other session that signed in with the admin password ends. You stay signed in. IAM users and their keys do not change';
  return multiInstance ? `${base}. Sessions on the other proxy instances stay until they expire` : base;
}
