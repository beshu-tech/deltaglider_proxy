// A refused config write answers 400/422 WITH its result body (`ok: false`,
// error, warnings, diff). The client returns that body to the caller's
// `ok: false` UI instead of throwing it away as a generic error.
import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import {
  ApiError,
} from '../errorHandling';
import {
  applyConfigYaml,
  changeAdminPassword,
  putSection,
  recoverDb,
  validateConfigYaml,
  validateSection,
} from '../adminApi';
import { restoreSummaryLines } from '../components/admin/backupRestore';
import { json, mockFetch } from '../test/fetchMock';
import { sectionRead } from '../test/sectionRead';

let http: ReturnType<typeof mockFetch>;
beforeEach(() => {
  http = mockFetch();
});
afterEach(() => vi.unstubAllGlobals());

const refusal = {
  ok: false,
  error: 'buckets.releases: unknown backend hetzner-fsn2',
  warnings: ['a new warning'],
  existing_warnings: ['an old warning'],
  diff: { storage: { 'buckets.releases.backend': { before: 'hetzner-fsn1', after: 'hetzner-fsn2' } } },
};

test('a 422 section validate refusal reaches the caller with its warnings and diff', async () => {
  http.on('POST', '/_/api/admin/config/section/storage/validate', json(refusal, 422));
  await expect(validateSection('storage', {}, await sectionRead(http, 'storage', {}, '"v1"'))).resolves.toEqual(refusal);
});

test('a 400 section PUT refusal reaches the caller', async () => {
  http.on('PUT', '/_/api/admin/config/section/storage', json(refusal, 400));
  await expect(putSection('storage', {}, await sectionRead(http, 'storage', {}, '"v1"'))).resolves.toMatchObject({ ok: false, error: refusal.error });
});

test('a 400 document validate and apply refusal reach the caller', async () => {
  http.on('POST', '/_/api/admin/config/validate', json({ ok: false, error: 'bad yaml', warnings: ['w'] }, 400));
  await expect(validateConfigYaml('x: [')).resolves.toEqual({ ok: false, error: 'bad yaml', warnings: ['w'] });
  http.on('POST', '/_/api/admin/config/apply', json({ applied: false, persisted: false, requires_restart: false, warnings: [], error: 'refused' }, 422));
  await expect(applyConfigYaml('x: 1')).resolves.toMatchObject({ applied: false, error: 'refused' });
});

test('a failure without a result body still throws', async () => {
  http.on('POST', '/_/api/admin/config/section/storage/validate', json({ error: 'internal' }, 500));
  await expect(validateSection('storage', {}, await sectionRead(http, 'storage', {}, '"v1"'))).rejects.toBeInstanceOf(ApiError);
});

test('a refused password change returns the server sentence', async () => {
  http.on('PUT', '/_/api/admin/password', json({ ok: false, error: 'Current password is incorrect' }, 403));
  await expect(changeAdminPassword('a', 'b')).resolves.toEqual({ ok: false, error: 'Current password is incorrect' });
});

test('a lockout on a password change names the wait, not the code', async () => {
  const lockout = (headers: Record<string, string>) =>
    new Response(
      JSON.stringify({ ok: false, error: 'too_many_attempts', message: 'Too many failed sign-in attempts.', retry_after_secs: 540 }),
      { status: 429, headers: { 'content-type': 'application/json', ...headers } },
    );
  http.on('PUT', '/_/api/admin/password', () => lockout({ 'retry-after': '540' }));
  await expect(changeAdminPassword('a', 'b')).resolves.toEqual({
    ok: false,
    error: 'Too many wrong passwords. Try again in 9 min.',
  });
  // No header: the body's wait. Neither: no number, still no raw code.
  http.on('PUT', '/_/api/admin/password', () => lockout({}));
  await expect(changeAdminPassword('a', 'b')).resolves.toMatchObject({ error: 'Too many wrong passwords. Try again in 9 min.' });
  http.on('PUT', '/_/api/admin/password', () =>
    new Response(JSON.stringify({ ok: false, error: 'too_many_attempts' }), {
      status: 429,
      headers: { 'content-type': 'application/json' },
    }),
  );
  await expect(changeAdminPassword('a', 'b')).resolves.toEqual({
    ok: false,
    error: 'Too many wrong passwords. Wait a few minutes, then try again.',
  });
});

test('a wrong recovery key returns the server sentence, without a status prefix', async () => {
  http.on('POST', '/_/api/admin/recover-db', json({ success: false, error: 'The key does not open the encrypted database' }, 401));
  await expect(recoverDb('k')).resolves.toEqual({ success: false, error: 'The key does not open the encrypted database' });
});

test('the restore summary names renamed users and contained rules', () => {
  const base = { users_created: 2, users_skipped: 0, groups_created: 1, groups_skipped: 0, memberships_created: 1, restored: { config: true, secrets: true, users: true } };
  expect(restoreSummaryLines(base, 'preserve-bootstrap')).toHaveLength(4);
  const lines = restoreSummaryLines({
    ...base,
    users_renamed: ['dana -> dana-2'],
    contained_rules: ['user dana: rule 1'],
  }, 'preserve-bootstrap');
  expect(lines.join('\n')).toContain('dana -> dana-2');
  expect(lines.join('\n')).toContain('user dana: rule 1');
});

test('the restore summary names the users imported disabled for want of a secret', () => {
  const base = { users_created: 2, users_skipped: 0, groups_created: 0, groups_skipped: 0, memberships_created: 0, restored: { config: true, secrets: true, users: true } };
  expect(restoreSummaryLines(base, 'preserve-bootstrap').join('\n')).not.toContain('no usable secret');
  const one = restoreSummaryLines({ ...base, users_need_secret: ['backup-bot'] }, 'preserve-bootstrap').join('\n');
  expect(one).toContain('1 user was imported disabled');
  expect(one).toContain('backup-bot');
  expect(one).toContain('Set a new secret');
  const two = restoreSummaryLines({ ...base, users_need_secret: ['admin', 'backup-bot'] }, 'preserve-bootstrap').join('\n');
  expect(two).toContain('2 users were imported disabled');
  expect(two).toContain('admin, backup-bot');
  const declarative = restoreSummaryLines({ ...base, users_need_secret: ['backup-bot'], declarative_iam: true }, 'preserve-bootstrap').join('\n');
  expect(declarative).toContain('access.iam_users');
  expect(declarative).not.toContain('then enable the user');
});

test('the restore summary names the user that the bootstrap key became', () => {
  const base = { users_created: 1, users_skipped: 0, groups_created: 0, groups_skipped: 0, memberships_created: 0, restored: { config: true, secrets: true, users: true } };
  expect(restoreSummaryLines(base, 'preserve-bootstrap').join('\n')).not.toContain('bootstrap access key');
  const lines = restoreSummaryLines({ ...base, bootstrap_user: 'legacy-admin-2' }, 'preserve-bootstrap').join('\n');
  expect(lines).toContain('The bootstrap access key is now the admin user legacy-admin-2');
});

test('the restore summary says when the bootstrap password was kept', () => {
  const base = { users_created: 0, users_skipped: 0, groups_created: 0, groups_skipped: 0, memberships_created: 0, restored: { config: true, secrets: true, users: true } };
  const note = 'The bootstrap password was kept: only a session that logged in with the bootstrap password may replace it.';
  const lines = restoreSummaryLines({ ...base, bootstrap_password: note }, 'preserve-bootstrap');
  expect(lines).toContain(note);
  expect(lines[lines.length - 1]).toBe('The page reloads to show the restored state.');
  expect(restoreSummaryLines(base, 'preserve-bootstrap').join('\n')).not.toContain('bootstrap');
});

test('the restore summary names the jobs and warnings of the restored config', () => {
  const base = { users_created: 0, users_skipped: 0, groups_created: 0, groups_skipped: 0, memberships_created: 0, restored: { config: true, secrets: true, users: true } };
  const lines = restoreSummaryLines({ ...base, warnings: ["a re-encrypt job (job 7) runs for bucket 'releases'"] }, 'config-only');
  expect(lines).toContain("A re-encrypt job (job 7) runs for bucket 'releases'.");
});

test('a config-only restore is one plain sentence with no user counts', () => {
  const none = { users_created: 0, users_skipped: 0, groups_created: 0, groups_skipped: 0, memberships_created: 0, restored: { config: true, secrets: true, users: true } };
  const lines = restoreSummaryLines(none, 'config-only');
  expect(lines).toEqual([
    'The config, backends, bucket policies and secrets of the backup are restored, and the users, groups, OIDC providers and admin password stay as they were.',
  ]);
});

test('an IAM restore names the deleted entries only when there are some', () => {
  const base = { users_created: 2, users_skipped: 1, groups_created: 1, groups_skipped: 0, memberships_created: 0, restored: { config: true, secrets: true, users: true } };
  const quiet = restoreSummaryLines(base, 'iam-only').join('\n');
  expect(quiet).toContain('2 users, 1 group and 0 OIDC identities imported (1 skipped).');
  expect(quiet).not.toContain('deleted');
  const loud = restoreSummaryLines({ ...base, users_deleted: 3, groups_deleted: 1 }, 'full').join('\n');
  expect(loud).toContain('3 users and 1 group that the backup does not hold were deleted.');
  expect(loud).toContain('The config, backends, bucket policies and secrets of the backup are restored.');
  expect(restoreSummaryLines(base, 'iam-only').join('\n')).not.toContain('of the backup are restored');
  expect(quiet).toContain('Every session of an IAM user or an OIDC sign-in on this node ended');
});
