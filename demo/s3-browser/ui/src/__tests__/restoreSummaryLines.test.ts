import { expect, test } from 'vitest';
import { restoreSummaryLines } from '../components/admin/backupRestore';

const none = { users_created: 0, users_skipped: 0, groups_created: 0, groups_skipped: 0, memberships_created: 0 };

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
