import { describe, expect, test } from 'vitest';
import type { JobRow } from '../jobsView';
import { bucketJobs, jobStateText, jobTitle, jobTone, migrateEncryptionText, movesText, targetSubtitle, whileMigratingText } from '../next/bucketJobsView';
import { bucketKeyEff, eff, inheritedAesEff } from '../test/encryption';

const target = { name: 'local-disk', backendType: 'filesystem', encryptionText: 'plaintext', health: 'healthy', gated: false };

function row(over: Partial<JobRow>): JobRow {
  return { id: 'maintenance:1', kind: 'migrate', name: 'releases', scope: { bucket: 'releases', target: 'local-disk' }, trigger: 'oneoff', status: 'running', progress: { processed: 0, bytes: 0, failed: 0, skipped: 0 }, detail: {}, ...over } as JobRow;
}

describe('the dialog words', () => {
  test('what moves comes from the counter', () => {
    expect(movesText({ logical_bytes: 4 * 1024 ** 3, stored_bytes: 1, object_count: 1 })).toBe('4.0 GiB in 1 object');
    expect(movesText(null)).toBeNull();
  });

  test('a gated target says why; another one names type, encryption and health', () => {
    expect(targetSubtitle(target)).toBe('filesystem · plaintext · healthy');
    expect(targetSubtitle({ ...target, gated: true, health: 'unreachable' })).toBe('Unavailable: unreachable. Every copy to it would fail');
  });

  test('the encryption after the move, per case', () => {
    expect(migrateEncryptionText(eff(), undefined, false)).toMatch(/^Choose the backend/);
    expect(migrateEncryptionText(bucketKeyEff(), target, false)).toMatch(/own encryption moves with it/);
    expect(migrateEncryptionText(inheritedAesEff('h', 'k'), target, true)).toMatch(/written as plaintext/);
    expect(migrateEncryptionText(eff(), target, false)).toBe('Every copy on local-disk is written with the encryption of local-disk: plaintext');
  });

  test('while it runs: a read-only bucket keeps its reason', () => {
    expect(whileMigratingText(null)).toMatch(/temporary 503/);
    expect(whileMigratingText('Read-only: no atomic writes.')).toMatch(/^Read-only: no atomic writes\. Reads keep working; uploads and deletes stay refused/);
  });
});

describe('the job group', () => {
  test('the active job wins; with none, the newest ended migrate or re-encrypt of the bucket', () => {
    const rows = [
      row({ id: 'a', status: 'failed', finished_at: 10 }),
      row({ id: 'b', status: 'completed', kind: 'reencrypt', finished_at: 20 }),
      row({ id: 'c', status: 'completed', kind: 'delete', finished_at: 30 }),
      row({ id: 'd', status: 'completed', scope: { bucket: 'other' }, finished_at: 40 }),
    ];
    expect(bucketJobs(rows, 'Releases')).toEqual({ active: null, last: rows[1] });
    const active = row({ id: 'e', status: 'cancelling' });
    expect(bucketJobs([...rows, active], 'releases')).toEqual({ active, last: null });
  });

  test('titles, states and tones', () => {
    expect(jobTitle(row({}))).toBe('Migration to local-disk');
    expect(jobTitle(row({ kind: 'reencrypt' }))).toBe('Re-Encryption');
    expect(jobStateText(row({ phase: 'verify' }))).toBe('Running: verifying the copies');
    expect(jobStateText(row({ status: 'queued' }))).toBe('Waiting to start');
    expect(jobTone(row({ status: 'failed' }))).toBe('bad');
    expect(jobTone(row({ status: 'cancelled' }))).toBe('warn');
  });
});
