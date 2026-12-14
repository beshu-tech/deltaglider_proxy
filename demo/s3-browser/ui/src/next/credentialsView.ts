// Pure logic of Settings › Credentials & Mode on the new interface: the access-section patches and the words of each change. No React, no I/O.
import type { IamMode } from '../adminApi';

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
    authMode: body.authentication === 'none' ? 'none' : 'auto',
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

/** What a switch of IAM mode does, for the confirmation step. */
export function iamModeEffect(to: IamMode): string {
  return to === 'declarative'
    ? 'The YAML configuration becomes the source of users, groups, providers and mapping rules. Each apply makes the user database match it: users, groups and providers that it does not list are deleted, also the user you signed in as. The Users, Groups and External Authentication pages turn read-only'
    : 'The Users, Groups and External Authentication pages become editable. The user database stays as it is, and the YAML lists of users and groups are no longer applied';
}

export const AUTH_MODE_OPTIONS = [
  { value: 'auto' as const, label: 'Auto-detect', subtitle: 'Signing is required when IAM users or bootstrap credentials exist' },
  { value: 'none' as const, label: 'Open access', subtitle: 'No request is checked. For development only' },
];

/** The merge patch of an authentication mode change: null removes the key, which is auto-detect (absent would keep the old value). */
export function authModePatch(mode: AuthMode): { authentication: 'none' | null } {
  return { authentication: mode === 'none' ? 'none' : null };
}

export function authModeEffect(to: AuthMode): string {
  return to === 'none'
    ? 'The proxy checks no S3 request. Anyone who can reach it can read, write and delete every object'
    : 'S3 clients must sign every request when IAM users or bootstrap credentials exist. Unsigned clients are refused then';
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

/** What the new pair does to S3 clients, for the confirmation step. */
export function bootstrapEffect(form: BootstrapForm, running: string | null): string {
  const key = form.accessKeyId.trim();
  if (running === null) return `S3 clients can sign with ${key} and its secret from now on`;
  if (key !== running) return `S3 clients that sign with ${running} are refused after the change. They must sign with ${key} and its new secret`;
  return `S3 clients that sign with ${running} and the old secret are refused after the change`;
}

export function removeBootstrapText(key: string): string {
  return `S3 clients that sign with ${key} are refused from now on. IAM users keep working, and the admin password does not change`;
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

/** True for every caller: the server ends the other password sessions and keeps the one that sends the change (install_bootstrap_hash). */
export const PASSWORD_EFFECT = 'Every other session that signed in with the admin password ends. You stay signed in. IAM users and their keys do not change';
