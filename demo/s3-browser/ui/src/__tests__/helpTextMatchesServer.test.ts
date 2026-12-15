/**
 * Help texts that state a server behaviour. Each case names the server rule
 * that it must match, so a copy change that contradicts the server fails here.
 */
import { readFileSync } from 'node:fs';
import { expect, test } from 'vitest';

const src = (rel: string) => readFileSync(new URL(`../${rel}`, import.meta.url), 'utf8');

// event_delivery.rs inactive_prune_floor: with delivery off, the outbox keeps
// an event until event-driven replication consumes it (keeps all while no
// replication cursor is active), and prunes it at once only with replication off.
test('Enable delivery help matches the outbox prune rule', () => {
  const panel = src('components/WebhookDeliveryPanel.tsx');
  expect(panel).not.toContain('events are not kept for later');
  expect(panel).toContain('helpText={ENABLE_HELP}');
  expect(src('components/eventDeliveryTexts.ts')).toMatch(/ENABLE_HELP =[\s\S]{0,800}replication/);
});

// The backup buttons live in the last card of the System page (RecoveryPanel,
// "Download backup"); there is no Backup entry in the account menu.
test('texts that point at the backup name the System page', () => {
  for (const f of ['components/CopySectionYamlButton.tsx', 'components/IamSourceBanner.tsx']) {
    expect(src(f), f).not.toMatch(/Avatar menu|use Backup →|Full Backup/);
  }
  expect(src('components/CopySectionYamlButton.tsx')).toContain('System → System');
  expect(src('components/IamSourceBanner.tsx')).toMatch(/download a backup[\s\S]*System page/);
  expect(src('components/RecoveryPanel.tsx')).toContain('Download backup');
});

// The page-level switch (storage.replication.enabled) is "Run replication
// rules" at the top of the Replication page; the rule's help names it by its
// label, not a "global scheduler".
test('replication Enabled help names the page switch by its label', () => {
  const s = src('components/ReplicationRuleFields.tsx');
  expect(s).not.toContain('The global scheduler must also be enabled');
  expect(s).toContain('Run replication rules');
  expect(src('components/jobs/RulesPanel.tsx')).toContain('Run replication rules');
});

// BackendsPanel opens ReencryptProposalModal after an encryption apply, and
// BucketCard has "Re-encrypt existing objects": the alert must name that job.
test('encryption alert names the re-encrypt job for old objects', () => {
  const s = src('components/BackendEncryptionEditor.tsx');
  expect(s).toMatch(/Applies to newly written objects only[\s\S]{0,800}re-encrypt job/);
  expect(s).toContain('Re-encrypt existing objects');
});

// config/mod.rs persist writes a GUI-set AES key into the config file in
// plain text (0600 for a new file; a rewrite keeps mode & 0o660).
test('the generated-key panel says the key goes into the config file', () => {
  const s = src('components/BackendEncryptionEditor.tsx');
  expect(s).toMatch(/plain text[\s\S]{0,300}config file/);
  expect(s).toContain('encryptionKeyEnvVar(backendName)');
});
