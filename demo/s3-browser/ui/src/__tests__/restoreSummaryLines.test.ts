import { expect, test } from 'vitest';
import { RESTORE_IAM_MODES, RESTORE_NODE_SETTINGS, restoredNothing, restoreSummaryLines } from '../components/admin/backupRestore';

const none = { users_created: 0, users_skipped: 0, groups_created: 0, groups_skipped: 0, memberships_created: 0, restored: { config: true, secrets: true, users: true } };

test('a restore says which settings of this node it kept', () => {
  const kept = 'This node keeps its own listen address 127.0.0.1:9000. The backup has 127.0.0.1:9001.';
  const lines = restoreSummaryLines({ ...none, node_settings: [kept] }, 'full');
  expect(lines).toContain(kept);
});

test('the sentence about the admin password is shown', () => {
  const lines = restoreSummaryLines({ ...none, bootstrap_password: 'The admin password is now the password of the backup.' }, 'full');
  expect(lines).toContain('The admin password is now the password of the backup.');
});

test('a restart sentence shows in plain words', () => {
  const lines = restoreSummaryLines({ ...none, warnings: ['listen address changed to 127.0.0.1:9001 — restart required'] }, 'full');
  expect(lines.join(' ')).toContain('Listen address changed to 127.0.0.1:9001 — restart required.');
  expect(lines.join(' ')).not.toMatch(/listen_addr/i);
});

test('R36-3: both node-settings choices name all four settings', () => {
  for (const m of RESTORE_NODE_SETTINGS) {
    for (const word of ['listen address', 'TLS', 'thread count', 'config sync bucket']) {
      expect(m.label, `${m.node}: ${word}`).toContain(word);
    }
  }
});

test('R36-5: a zip with no secrets file and no users section does not claim them', () => {
  const older = { ...none, restored: { config: true, secrets: false, users: false } };
  for (const mode of ['full', 'preserve-bootstrap'] as const) {
    const text = restoreSummaryLines(older, mode).join(' ');
    expect(text, mode).toContain('The config, backends and bucket policies of the backup are restored.');
    expect(text, mode).toContain('The backup has no secrets file, so no secrets were restored.');
    expect(text, mode).toContain('The backup has no users section');
    expect(text, mode).not.toMatch(/0 users|imported|and secrets of the backup/);
    expect(text, mode).not.toContain('Nothing was restored');
  }
});

test('R36-5: users only, and the zip has no users section: the result says nothing was restored', () => {
  const lines = restoreSummaryLines({ ...none, restored: { config: false, secrets: false, users: false } }, 'iam-only');
  expect(lines[0]).toBe('Nothing was restored.');
  expect(restoredNothing({ ...none, restored: { config: false, secrets: false, users: false } })).toBe(true);
  expect(restoredNothing(none)).toBe(false);
  expect(lines.join(' ')).toContain('The backup has no users section');
  expect(lines.join(' ')).not.toMatch(/imported|config/);
});

test('R38-9: a result that restored nothing does not say the page reloads to show the restored state', () => {
  const nothing = { ...none, restored: { config: false, secrets: false, users: false } };
  for (const mode of ['iam-only', 'full'] as const) expect(restoreSummaryLines(nothing, mode).join(' '), mode).not.toMatch(/reload/);
  expect(restoreSummaryLines(none, 'full').join(' ')).toContain('The page reloads to show the restored state.');
});

test('the result names each backup entry that the restore skipped, with the reason', () => {
  const why = 'user frank-0a1b2c3d4e5f in the backup is skipped: a user that a sign-in created needs its sign-in uid; the person signs in again';
  const lines = restoreSummaryLines({ ...none, users_skipped: 1, other_identities: [why] }, 'full');
  expect(lines).toContain('User frank-0a1b2c3d4e5f in the backup is skipped: a user that a sign-in created needs its sign-in uid; the person signs in again.');
});

test('a user restore says that a session of the admin password stays, not that every session ends', () => {
  const text = restoreSummaryLines(none, 'full').join(' ');
  expect(text).not.toMatch(/Every IAM session on this node ended/);
  expect(text).toContain('A session that signed in with the admin password stays');
  for (const m of RESTORE_IAM_MODES) {
    expect(m.help, m.iam).not.toMatch(/yours too/);
    expect(m.help, m.iam).toContain('A session that signed in with the admin password stays');
  }
});

test('R63-4 the restore text names only the jobs that it stops: those of IAM and OIDC users, not those of the admin password', () => {
  for (const m of RESTORE_IAM_MODES) {
    expect(m.help, m.iam).not.toMatch(/stops every delete, copy and move job/);
    expect(m.help, m.iam).toContain('The delete, copy and move jobs that these users started on this node stop');
    expect(m.help, m.iam).toContain('A session that signed in with the admin password stays, and its jobs go on.');
  }
  const after = restoreSummaryLines(none, 'full').join(' ');
  expect(after).not.toMatch(/every delete, copy and move job on this node stopped/);
  expect(after).toContain('the delete, copy and move jobs that these users started on this node stopped. A session that signed in with the admin password stays, and its jobs go on.');
});
