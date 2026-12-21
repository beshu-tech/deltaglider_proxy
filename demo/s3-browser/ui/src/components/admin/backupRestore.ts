/** The restore choices of a full backup and the words of its result. Pure. */
import type { ImportBackupMode, ImportBackupResult, ImportIamMode } from '../../adminApi';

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

/** How an IAM-writing restore treats the users and groups that exist now. */
export const RESTORE_IAM_MODES: { iam: ImportIamMode; label: string; help: string }[] = [
  {
    iam: 'replace',
    label: 'Replace (point in time)',
    help: 'After the restore, users, groups and OIDC providers are exactly those in the backup. Entries that the backup does not hold are deleted, and entries that it holds are overwritten.',
  },
  {
    iam: 'merge',
    label: 'Merge (keep existing)',
    help: 'Entries that the backup does not hold are kept. Entries that exist now are not overwritten; only missing ones are added.',
  },
];

/**
 * Pure: the paragraphs of the "Backup restored" dialog. Users that the
 * restore renamed (their name was taken), users it imported disabled (no
 * usable secret), policy rules it kept
 * contained (a condition the proxy cannot evaluate) and a kept bootstrap
 * password are named, because the operator must check them.
 */
export function restoreSummaryLines(result: ImportBackupResult): string[] {
  const ext = result.external_identities_created ?? 0;
  const lines = [
    `${n(result.users_created)} users, ${n(result.groups_created)} groups and ${n(ext)} OIDC identities imported (${n(result.users_skipped)} skipped); ${n(result.users_deleted ?? 0)} users and ${n(result.groups_deleted ?? 0)} groups that the backup does not hold were deleted.`,
  ];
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
  lines.push('The page reloads to show the restored state.');
  return lines;
}

