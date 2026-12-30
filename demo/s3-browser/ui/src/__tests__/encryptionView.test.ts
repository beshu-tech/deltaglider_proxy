// The choices, requests and words of the encryption dialogs; a text that states server behaviour names its fact.
import { expect, test } from 'vitest';
import type { LegacyKeyUsage } from '../adminApi';
import { usageSummary } from '../legacyKeyUsage';
import {
  appliedText, backendChange, backendChoices, backendConfirm, backendInputProblem, backendPatch, bucketChange, bucketChoiceRows, bucketKeyProblems,
  enablesEncryption, KEY_SLOT_REASON, keyChangeBlocked, keyFileNote, refusalText, reviewFacts, type BucketKeyInput,
} from '../next/encryptionView';
import { bucketKeyEff, eff } from '../test/encryption';
import { citeProblems, fact } from '../test/serverFacts';

const FACTS = {
  fileMode: fact('a rewritten config file keeps the owner and group permissions of the old one; a new one is readable by its owner only', ['config/mod.rs', '.map(|m| m.permissions().mode() & 0o660)'], ['config/mod.rs', '.unwrap_or(0o600);']),
  noneDowngrade: fact('turning a backend off asks for the backend:<name> downgrade token', ['config/encryption_state.rs', 'Self::Backend(name) => write!(f, "backend:{name}"),']),
};

test('the facts of the texts hold', () => {
  expect(citeProblems(FACTS)).toEqual([]);
});

test(`the key file note says what the write does to the file (${FACTS.fileMode.says})`, () => {
  const note = keyFileNote('DGP_BACKEND_HETZNER_FSN1_ENCRYPTION_KEY');
  expect(note).toContain('readable only by its owner');
  expect(note).toContain('keeps the owner and group permissions');
  expect(note).toContain('DGP_BACKEND_HETZNER_FSN1_ENCRYPTION_KEY');
});

const none = { mode: 'none', has_key: false, shim_active: false } as const;
const aes = { mode: 'aes256-gcm-proxy', has_key: true, key_id: 'k1', shim_active: false } as const;
const blockedOf = (cs: ReturnType<typeof backendChoices>) => Object.fromEntries(cs.map((c) => [c.value, c.blocked]));

test('a local filesystem backend offers no S3 encryption (R1-22)', () => {
  const cas = { verdict: 'cas-verified', via: 'probe' } as const;
  const blocked = blockedOf(backendChoices(none, 'local-disk', cas, 'filesystem'));
  expect(blocked['sse-kms']).toMatch(/S3 backend/);
  expect(blocked['sse-s3']).toMatch(/S3 backend/);
  expect(blocked['aes256-gcm-proxy']).toBeNull();
  expect(blockedOf(backendChoices(none, 'hetzner-fsn1', cas, 's3'))['sse-kms']).toBeNull();
});

test('backend choices: the mode in use, atomic writes and the key slot gate them', () => {
  const cas = { verdict: 'cas-verified', via: 'probe' } as const;
  expect(blockedOf(backendChoices(none, 'hetzner-fsn1', cas))).toEqual({ none: 'In use', 'aes256-gcm-proxy': null, 'sse-kms': null, 'sse-s3': null });
  expect(blockedOf(backendChoices(aes, 'hetzner-fsn1', cas))['aes256-gcm-proxy']).toMatch(/^In use\. Rotate Key/);
  expect(blockedOf(backendChoices({ ...none, mode: 'sse-kms' }, 'hetzner-fsn1', cas))['sse-kms']).toBeNull();
  expect(blockedOf(backendChoices(none, 'hetzner-fsn1', { verdict: 'non-cas' }))['aes256-gcm-proxy']).toMatch(/atomic writes/);
  expect(blockedOf(backendChoices(none, 'hetzner-fsn1', undefined))['aes256-gcm-proxy']).toBeNull();
  expect(blockedOf(backendChoices(none, 'hetzner-fsn1', { verdict: 'unknown', reason: 'timeout' }))['aes256-gcm-proxy']).toMatch(/could not verify/);
  const slot = { ...aes, shim_active: true };
  expect(keyChangeBlocked(slot)).toBe(true);
  expect(keyChangeBlocked({ ...none, shim_active: true })).toBe(false);
  for (const c of backendChoices(slot, 'hetzner-fsn1', cas)) expect(c.blocked).toBe(KEY_SLOT_REASON);
});

test('backend patch: a rotation moves the current key id to legacy_key_id and asks the server for a new one', () => {
  const key = 'a'.repeat(64);
  expect(backendPatch({ kind: 'aes', key }, aes)).toMatchObject({ mode: 'aes256-gcm-proxy', key, key_id: null, legacy_key_id: 'k1' });
  expect(backendPatch({ kind: 'aes', key }, none)).not.toHaveProperty('legacy_key_id');
  expect(backendPatch({ kind: 'sse-kms', kmsKeyId: ' alias/x ', bucketKeyEnabled: false }, none)).toEqual({ mode: 'sse-kms', kms_key_id: 'alias/x', bucket_key_enabled: false });
  expect(backendPatch({ kind: 'none' }, aes)).toEqual({ mode: 'none' });
});

test(`backend confirm: only turning encryption off from another mode confirms (${FACTS.noneDowngrade.says})`, () => {
  expect(backendConfirm('hetzner-fsn1', aes, { kind: 'none' })).toEqual({ backendDowngrades: ['hetzner-fsn1'] });
  expect(backendConfirm('hetzner-fsn1', none, { kind: 'none' })).toBeUndefined();
  expect(backendConfirm('hetzner-fsn1', none, { kind: 'sse-s3' })).toBeUndefined();
});

test('backend input: KMS needs an id and the proxy key needs its confirmation', () => {
  expect(backendInputProblem(null, null, false)).toMatch(/Choose/);
  expect(backendInputProblem(backendChange('sse-kms', '', '  ', true), 'sse-kms', false)).toBe('Enter the KMS key ARN or alias');
  expect(backendInputProblem(backendChange('sse-kms', '', 'alias/x', true), 'sse-kms', false)).toBeNull();
  expect(backendInputProblem(backendChange('aes256-gcm-proxy', 'a'.repeat(64), '', true), 'aes256-gcm-proxy', false)).toBe('Confirm that you stored the key');
  expect(backendInputProblem(backendChange('aes256-gcm-proxy', 'a'.repeat(64), '', true), 'aes256-gcm-proxy', true)).toBeNull();
});

const goodKey: BucketKeyInput = { source: 'generate', key: 'ab'.repeat(32), keyId: 'releases-2026-12', tail: 'ababab' };

test('bucket key problems: id rules, used ids, key shape and the last 6 characters', () => {
  expect(bucketKeyProblems(goodKey, [])).toEqual({});
  expect(bucketKeyProblems({ ...goodKey, keyId: 'bad id!' }, []).keyId).toMatch(/1 to 64/);
  expect(bucketKeyProblems(goodKey, ['releases-2026-12']).keyId).toMatch(/already uses key id/);
  expect(bucketKeyProblems({ ...goodKey, tail: 'ababaa' }, []).tail).toMatch(/not the last 6/);
  expect(bucketKeyProblems({ ...goodKey, tail: 'ab' }, []).tail).toMatch(/Type the last 6/);
  expect(bucketKeyProblems({ ...goodKey, source: 'paste', tail: '' }, [])).toEqual({});
  expect(bucketKeyProblems({ ...goodKey, source: 'paste', key: 'xyz' }, []).key).toMatch(/64 hexadecimal/);
});

test('bucket change: nothing while the input is incomplete; a rotation always carries a key', () => {
  expect(bucketChange('bucket-key', false, { ...goodKey, tail: '' }, [], { id: '', bucketKey: true })).toBeNull();
  expect(bucketChange('bucket-key', false, goodKey, [], { id: '', bucketKey: true })).toEqual({ kind: 'bucket-key', key: goodKey.key, keyId: goodKey.keyId });
  expect(bucketChange(null, true, goodKey, [], { id: '', bucketKey: true })).toMatchObject({ kind: 'bucket-key' });
  expect(bucketChange('sse-kms', false, goodKey, [], { id: ' ', bucketKey: true })).toBeNull();
  expect(bucketChange('sse-kms', false, goodKey, [], { id: 'alias/b', bucketKey: false })).toEqual({ kind: 'sse-kms', kmsKeyId: 'alias/b', bucketKeyEnabled: false });
  expect(bucketChange('inherit', false, goodKey, [], { id: '', bucketKey: true })).toEqual({ kind: 'inherit' });
  expect(bucketChange(null, false, goodKey, [], { id: '', bucketKey: true })).toBeNull();
});

test('bucket choice rows: a bucket key blocks Inherit, and no atomic writes blocks the bucket key', () => {
  const cas = { verdict: 'cas-verified', via: 'probe' } as const;
  const rows = (e: ReturnType<typeof eff>, cap: Parameters<typeof bucketChoiceRows>[1]) => Object.fromEntries(bucketChoiceRows(e, cap).map((r) => [r.value, r.blocked]));
  expect(rows(bucketKeyEff(), cas).inherit).toMatch(/must stay readable/);
  expect(rows(eff({ bucket_modes: ['none', 'aes256-gcm-proxy'] }), { verdict: 'non-cas' })['bucket-key']).toMatch(/atomic writes/);
});

test('enablesEncryption: only a change that starts to encrypt a plaintext bucket', () => {
  const plain = eff({ encrypts: false });
  expect(enablesEncryption(plain, { kind: 'bucket-key', key: goodKey.key, keyId: 'k' })).toBe(true);
  expect(enablesEncryption(plain, { kind: 'off' })).toBe(false);
  expect(enablesEncryption(bucketKeyEff(), { kind: 'sse-s3' })).toBe(false);
});

test('review facts: the conversion, the versioning note once, the restart', () => {
  const f = reviewFacts({ conversion_preview: [{ bucket: 'releases', objects: 5, more: false, versioned: true }], warnings: ['x'], requires_restart: true, restart_reasons: ['listener'] });
  expect(f.conversion).toMatch(/5 objects/);
  expect(f.offersPurge).toBe(true);
  expect(f.restart).toEqual(['listener']);
  expect(reviewFacts({}).conversion).toBeNull();
  expect(reviewFacts({}).restart).toBeNull();
});

test('applied and refusal texts', () => {
  expect(appliedText('hetzner-fsn1', [])).toBe('Encryption of hetzner-fsn1 updated');
  expect(appliedText('hetzner-fsn1', [{ bucket: 'releases' }, { bucket: 'db-archive' }])).toContain('releases, db-archive');
  // A window with no job is never reported as a running job.
  const busy = appliedText('hetzner-fsn1', [], [{ bucket: 'releases', run: 'ab', reused: false, versioned: false, kind: 'active_job', reason: 'another job became active on the bucket during the apply' }]);
  expect(busy).not.toMatch(/Re-encrypt jobs encrypt/);
  expect(busy).toContain('No re-encrypt job started for releases: another job became active');
  expect(busy).toContain('When the other job ends, start the re-encrypt with Resume');
  expect(refusalText(undefined)).toMatch(/Nothing changed/);
});

const usage = (over: Partial<LegacyKeyUsage>): LegacyKeyUsage =>
  ({ legacy_key_id: 'old', complete: true, limit: 1000, buckets: ['releases'], objects_scanned: 12, references_scanned: 3, objects_under_legacy_key: 0, references_under_legacy_key: 0, errors: [], safe_to_clear: true, ...over }) as LegacyKeyUsage;

test('the legacy key scan says what it found', () => {
  expect(usageSummary(usage({}))).toBe('No object uses the legacy key id old. The check read 12 objects and 3 delta references in 1 bucket.');
  expect(usageSummary(usage({ objects_under_legacy_key: 1 }))).toMatch(/^1 object and 0 delta references still use/);
  expect(usageSummary(usage({ complete: false }))).toMatch(/stopped at its limit of 1,000 objects/);
  expect(usageSummary(usage({ errors: ['x'] }))).toMatch(/could not read everything/);
});
