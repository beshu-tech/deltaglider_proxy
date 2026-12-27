import { describe, expect, test } from 'vitest';
import type { JobRow } from '../jobsView';
import { busyJobForBucket } from '../jobsView';
import { bucketJobs, downgradeAckText, jobWritesText, lastJobNote, lastJobTone, jobStateText, jobTitle, jobTone, migrateEncryptionText, migrateRefusalText, migrateStopText, movesText, staleJobText, targetSubtitle, whileMigratingText } from '../next/bucketJobsView';
import { bucketKeyEff, eff, inheritedAesEff } from '../test/encryption';

const target = { name: 'local-disk', backendType: 'filesystem', encryptionText: 'plaintext', health: 'healthy', gated: false };

function row(over: Partial<JobRow>): JobRow {
  return { id: 'maintenance:1', kind: 'migrate', name: 'releases', scope: { bucket: 'releases', target: 'local-disk' }, trigger: 'oneoff', status: 'running', progress: { processed: 0, bytes: 0, failed: 0, skipped: 0 }, detail: {}, ...over } as JobRow;
}

describe('the dialog words', () => {
  test('what moves comes from the counter', () => {
    expect(movesText({ logical_bytes: 4 * 1024 ** 3, stored_bytes: 1, object_count: 1, approximate: false })).toBe('4.0 GiB in 1 object');
    expect(movesText({ logical_bytes: 4 * 1024 ** 3, stored_bytes: 1, object_count: 1, approximate: true })).toBe('≈ 4.0 GiB in 1 object');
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
    expect(migrateEncryptionText(eff(), target, false)).toBe('Every copy on local-disk takes the encryption of that backend: plaintext');
  });

  test('the downgrade acknowledgement follows the delete switch', () => {
    const kept = downgradeAckText({ target: 'local-disk', source: 'hetzner-fsn1', sourceEncryption: 'Encrypted · from hetzner-fsn1', deleteSource: false });
    expect(kept.title).toBe('I understand that the copies on local-disk are stored unencrypted');
    expect(kept.subtitle).toMatch(/encrypted originals stay on hetzner-fsn1/);
    const deleted = downgradeAckText({ target: 'local-disk', source: 'hetzner-fsn1', sourceEncryption: 'Encrypted · from hetzner-fsn1', deleteSource: true });
    expect(deleted.subtitle).toMatch(/deletes the encrypted originals on hetzner-fsn1/);
    expect(deleted.subtitle).toMatch(/only the plaintext copies stay/);
    expect(deleted.subtitle).not.toMatch(/keep their encryption/);
  });

  test('a stop deletes the copies; a failure can leave them, and its error says so', () => {
    expect(migrateStopText()).toMatch(/A stop before the switch-over deletes the copies on the target/);
    expect(migrateStopText()).toMatch(/After a failure the copies can stay on the target; the error of the job says so/);
    expect(migrateStopText()).not.toMatch(/a failure before the switch-over deletes/i);
  });

  test('a destination that holds objects: the refusal says what to do next', () => {
    const detail = "destination bucket 'releases' on backend 'local-disk' already holds 55 object(s). A migrate copies on top of them, so objects deleted at the source since that copy was made come back. Empty the destination first, or start the move again with \"Make the destination an exact mirror\" (API: \"target\": \"mirror\"): objects absent at the source are then deleted from the destination.";
    const text = migrateRefusalText(detail);
    expect(text).toMatch(/^The migration did not start\. Bucket releases on local-disk already holds 55 objects/);
    expect(text).toMatch(/To go on, turn on “Make the destination an exact mirror of the source” in Options/);
    expect(text).toMatch(/or empty bucket releases on local-disk/);
    expect(migrateRefusalText('Unknown target backend \'x\'')).toBe("The migration did not start. Unknown target backend 'x'");
  });

  test('while it runs: a read-only bucket keeps its reason', () => {
    const text = whileMigratingText(null);
    expect(text).toMatch(/503 until the migration ends/);
    expect(text).toMatch(/Storage > Jobs/);
    expect(text).not.toMatch(/temporary|short time/);
    expect(whileMigratingText('Read-only: no atomic writes.')).toMatch(/^Read-only: no atomic writes\. Reads keep working; uploads and deletes stay refused/);
  });
});

describe('what a running job means for writes', () => {
  test('a migrate refuses writes until it ends, never "a short time"', () => {
    const text = jobWritesText({ kind: 'migrate' }, true);
    expect(text).toMatch(/refused until the migration ends/);
    expect(text).not.toMatch(/short time/);
    expect(jobWritesText({ kind: 'reencrypt' }, true)).toMatch(/refused until the job ends/);
  });
});

describe('the job group', () => {
  test('the active job wins; with none, the newest ended one-off job of the bucket', () => {
    const rows = [
      row({ id: 'a', status: 'failed', finished_at: 10 }),
      row({ id: 'b', status: 'completed', kind: 'reencrypt', finished_at: 20 }),
      row({ id: 'c', status: 'completed', kind: 'delete', finished_at: 30 }),
      row({ id: 'd', status: 'completed', scope: { bucket: 'other' }, finished_at: 40 }),
      row({ id: 'r', status: 'completed', trigger: 'schedule', finished_at: 50 } as Partial<JobRow>),
    ];
    expect(bucketJobs(rows, 'Releases')).toEqual({ active: null, last: rows[2] });
    const active = row({ id: 'e', status: 'cancelling' });
    expect(bucketJobs([...rows, active], 'releases')).toEqual({ active, last: null });
  });

  test('any one-off job on the bucket is the active one, as on the classic Buckets page', () => {
    for (const kind of ['copy', 'delete', 'move', 'backfill-metadata', 'reencrypt', 'migrate']) {
      const rows = [row({ id: kind, kind, status: 'running' })];
      expect(bucketJobs(rows, 'releases').active).toBe(busyJobForBucket(rows, 'releases'));
      expect(bucketJobs(rows, 'releases').active).not.toBeNull();
    }
    expect(jobTitle(row({ kind: 'backfill-metadata' }))).toBe('Heal Metadata');
  });

  test('a job that ended with failed objects says so, even when its status is completed', () => {
    const partial = row({ kind: 'reencrypt', status: 'completed', progress: { processed: 19, bytes: 0, failed: 1, skipped: 0 } });
    expect(lastJobNote(partial)).toBe('1 object was not processed. Start the job again to retry it');
    expect(lastJobTone(partial)).toBe('warn');
    expect(lastJobNote(row({ status: 'failed', last_error: 'disk full' }))).toBe('Disk full');
    expect(lastJobNote(row({ status: 'completed' }))).toBeUndefined();
    expect(lastJobTone(row({ status: 'completed' }))).toBe('ok');
  });

  test('a poll that fails says the status is not current', () => {
    expect(staleJobText()).toMatch(/not current/);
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
