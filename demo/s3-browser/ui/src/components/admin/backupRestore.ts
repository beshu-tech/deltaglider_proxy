/** The restore choices of a full backup and the words of its result. Pure. */
import type { ImportBackupMode, ImportBackupResult, ImportIamMode, ImportNodeSettings } from '../../adminApi';

const n = (x: number) => x.toLocaleString('en-US');

/** Every restore mode, in the order shown; `iam` marks modes that write IAM. */
export const RESTORE_MODES: { mode: ImportBackupMode; label: string; help: string; iam: boolean }[] = [
  {
    mode: 'preserve-bootstrap',
    label: 'Everything except the admin password',
    help: "Config, backends, bucket policies, users, groups, OIDC providers and secrets. Keeps this instance's admin password.",
    iam: true,
  },
  {
    mode: 'config-only',
    label: 'Config only',
    help: 'Config, backends and bucket policies. Users, groups, OIDC providers and the admin password stay as they are.',
    iam: false,
  },
  {
    mode: 'iam-only',
    label: 'Users and groups only',
    help: 'Users, groups and OIDC providers. Storage settings stay as they are.',
    iam: true,
  },
  {
    mode: 'full',
    label: 'Everything, including the admin password',
    help: "Everything in the backup. This instance takes the backup's admin password, unless DGP_BOOTSTRAP_PASSWORD_HASH sets it or this session did not sign in with the bootstrap password.",
    iam: true,
  },
];

/** What every restore of users costs on this node; shown before and after it. */
const RESTORE_ENDS_SESSIONS =
  'A restore of users ends every session of an IAM user or an OIDC sign-in on this node. The delete, copy and move jobs that these users started on this node stop, because each user gets a new node-local identity. A session that signed in with the admin password stays, and its jobs go on. Sign in again and start the stopped jobs again.';

/** How an IAM-writing restore treats the users and groups that exist now. */
export const RESTORE_IAM_MODES: { iam: ImportIamMode; label: string; help: string }[] = [
  {
    iam: 'replace',
    label: 'Replace (point in time)',
    help: 'After the restore, users, groups and OIDC providers are exactly those in the backup. Entries that the backup does not hold are deleted, and entries that it holds are overwritten. ' + RESTORE_ENDS_SESSIONS,
  },
  {
    iam: 'merge',
    label: 'Merge (keep existing)',
    help: 'Entries that the backup does not hold are kept. Entries that exist now are not overwritten; only missing ones are added. ' + RESTORE_ENDS_SESSIONS,
  },
];

/** Whether a restore that writes the config keeps the bind settings of this node. */
export const RESTORE_NODE_SETTINGS: { node: ImportNodeSettings; label: string; help: string }[] = [
  {
    node: 'keep',
    label: "Keep this node's listen address, TLS, thread count and config sync bucket",
    help: 'These four settings of this node stay as they are. A backup from another node cannot make this node fail to start.',
  },
  {
    node: 'backup',
    label: 'Take the listen address, TLS, thread count and config sync bucket of the backup',
    help: 'This node uses these four settings of the backup after the next restart.',
  },
];

const plural = (count: number, one: string, many: string) => `${n(count)} ${count === 1 ? one : many}`;

/** True when the restore wrote no config, no secrets and no users: its result must not read as a restored backup. */
export const restoredNothing = (result: ImportBackupResult): boolean => !result.restored.config && !result.restored.secrets && !result.restored.users;

/** The one end button of a restore result: a restore of nothing closes; any other reloads the page to show the restored state. */
export const restoreEnd = (result: ImportBackupResult): { label: 'Close' | 'Reload'; reloads: boolean } =>
  restoredNothing(result) ? { label: 'Close', reloads: false } : { label: 'Reload', reloads: true };

/** Pure: what a restore of `mode` did to the config and to the users, in one or two sentences; it names only what it restored. */
function restoreDidLines(result: ImportBackupResult, mode: ImportBackupMode): string[] {
  const { config, secrets, users } = result.restored;
  const lines: string[] = [];
  if (restoredNothing(result)) lines.push('Nothing was restored.');
  if (mode !== 'iam-only') {
    if (config && secrets) lines.push('The config, backends, bucket policies and secrets of the backup are restored.');
    else if (config) lines.push('The config, backends and bucket policies of the backup are restored.');
    else if (secrets) lines.push('The secrets of the backup are restored.');
    if (!config) lines.push('The backup has no config.yaml, so the config stays as it was.');
    if (!secrets) lines.push('The backup has no secrets file, so no secrets were restored.');
  }
  if (mode === 'config-only') {
    if (config && secrets) return ['The config, backends, bucket policies and secrets of the backup are restored, and the users, groups, OIDC providers and admin password stay as they were.'];
    lines.push('The users, groups, OIDC providers and admin password stay as they were.');
    return lines;
  }
  if (!users) {
    lines.push('The backup has no users section, so the users, groups and OIDC providers stay as they were.');
    return lines;
  }
  const ext = result.external_identities_created ?? 0;
  const deletedUsers = result.users_deleted ?? 0;
  const deletedGroups = result.groups_deleted ?? 0;
  const imported = `${plural(result.users_created, 'user', 'users')}, ${plural(result.groups_created, 'group', 'groups')} and ${plural(ext, 'OIDC identity', 'OIDC identities')} imported (${n(result.users_skipped)} skipped).`;
  const deleted =
    deletedUsers + deletedGroups > 0
      ? ` ${plural(deletedUsers, 'user', 'users')} and ${plural(deletedGroups, 'group', 'groups')} that the backup does not hold were deleted.`
      : '';
  lines.push(imported + deleted);
  lines.push('Every session of an IAM user or an OIDC sign-in on this node ended, and the delete, copy and move jobs that these users started on this node stopped. A session that signed in with the admin password stays, and its jobs go on. Sign in again and start the stopped jobs again.');
  return lines;
}

/**
 * Pure: the paragraphs of the "Backup restored" dialog. What the restore did
 * depends on its `mode`: a Config only restore never touches users, so it
 * says what it kept. Users that the
 * restore skipped (with the reason), renamed (their name was taken), imported disabled (no
 * usable secret), policy rules it kept
 * contained (a condition the proxy cannot evaluate) and a kept bootstrap
 * password are named, because the operator must check them.
 */
export function restoreSummaryLines(result: ImportBackupResult, mode: ImportBackupMode): string[] {
  const lines = restoreDidLines(result, mode);
  // Each entry is a sentence that names the skipped row and the reason.
  for (const why of result.other_identities ?? []) lines.push(`${why.charAt(0).toUpperCase()}${why.slice(1)}${/[.!?]$/.test(why) ? '' : '.'}`);
  const renamed = result.users_renamed ?? [];
  if (renamed.length > 0) {
    lines.push(
      `${renamed.length} user${renamed.length === 1 ? ' was' : 's were'} imported under a new name, because another user already had the name: ${renamed.join(', ')}.`,
    );
  }
  const needSecret = result.users_need_secret ?? [];
  if (needSecret.length > 0) {
    lines.push(
      `${needSecret.length} user${needSecret.length === 1 ? ' was' : 's were'} imported disabled, because the backup holds no usable secret access key for ${needSecret.length === 1 ? 'it' : 'them'}: ${needSecret.join(', ')}. ${
        result.declarative_iam
          ? 'The config manages the users: set the secret of each user in access.iam_users, then apply the config.'
          : 'Set a new secret for each user, then enable the user.'
      }`,
    );
  }
  if (result.bootstrap_user) {
    lines.push(
      `The bootstrap access key is now the admin user ${result.bootstrap_user}, so it keeps signing S3 requests.`,
    );
  }
  const contained = result.contained_rules ?? [];
  if (contained.length > 0) {
    lines.push(
      `${contained.length} policy rule${contained.length === 1 ? ' has' : 's have'} a condition that the proxy cannot evaluate. The rule is kept, but an Allow grants nothing and a Deny applies without its condition: ${contained.join('; ')}.`,
    );
  }
  if (result.bootstrap_password) {
    lines.push(result.bootstrap_password);
  }
  lines.push(...(result.node_settings ?? []));
  // The restored config's jobs and warnings, each as a sentence.
  for (const w of result.warnings ?? []) lines.push(`${w.charAt(0).toUpperCase()}${w.slice(1)}${/[.!?]$/.test(w) ? '' : '.'}`);
  // A config-only result is one sentence: its Reload button is the next step.
  if (mode !== 'config-only' && !restoredNothing(result)) lines.push('The page reloads to show the restored state.');
  return lines;
}

