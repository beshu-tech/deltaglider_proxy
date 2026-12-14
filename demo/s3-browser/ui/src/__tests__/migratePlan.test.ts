// The migrate start decisions that both interfaces use (they were inside MigrateBucketModal).
import { describe, expect, test } from 'vitest';
import type { BackendInfo } from '../adminApi';
import { confirmHeaderMap } from '../adminApi';
import { migrateCanStart, migrateDropsEncryption, migrateStartArgs, migrateTargetLabel, migrateTargets } from '../migratePlan';
import { bucketKeyEff, eff, inheritedAesEff } from '../test/encryption';

const PLAIN = { mode: 'none', has_key: false, shim_active: false } as const;
const AES = { mode: 'aes256-gcm-proxy', has_key: true, key_id: 'k1', shim_active: false } as const;
const AES_NO_KEY = { mode: 'aes256-gcm-proxy', has_key: false, shim_active: false } as const;

function backend(name: string, encryption: BackendInfo['encryption'], health?: NonNullable<BackendInfo['health']>['status']): BackendInfo {
  return {
    name,
    backend_type: 'filesystem',
    path: null,
    endpoint: null,
    region: null,
    force_path_style: null,
    has_credentials: false,
    encryption,
    ...(health ? { health: health === 'healthy' ? { probed_at: 1, status: health } : { probed_at: 1, status: health, detail: 'x' } } : {}),
  } as BackendInfo;
}

describe('migrateTargets', () => {
  test('lists every backend but the holder, in the picker words', () => {
    const all = [backend('hetzner-fsn1', AES, 'healthy'), backend('local-disk', PLAIN, 'erroring'), backend('aws-dr', AES, 'auth-rejected'), backend('spare', PLAIN)];
    const t = migrateTargets(all, 'hetzner-fsn1', true);
    expect(t.map(migrateTargetLabel)).toEqual([
      'local-disk (filesystem) · plaintext · erroring',
      'aws-dr (filesystem) · proxy AES-256-GCM · unavailable: credentials rejected',
      'spare (filesystem) · plaintext · never probed',
    ]);
    expect(t.map((x) => x.gated)).toEqual([false, true, false]);
  });

  test('nothing until the origins are loaded; all when the holder is unknown (classic picker)', () => {
    const all = [backend('a', PLAIN), backend('b', PLAIN)];
    expect(migrateTargets(all, null, false)).toEqual([]);
    expect(migrateTargets(all, null, true).map((t) => t.name)).toEqual(['a', 'b']);
  });
});

describe('migrateDropsEncryption', () => {
  test('inherited encryption onto a plaintext or keyless backend drops it', () => {
    const src = inheritedAesEff('hetzner-fsn1', 'k1');
    expect(migrateDropsEncryption(src, backend('local-disk', PLAIN))).toBe(true);
    expect(migrateDropsEncryption(src, backend('local-disk', AES_NO_KEY))).toBe(true);
    expect(migrateDropsEncryption(src, backend('local-disk', AES))).toBe(false);
  });

  test('a bucket that does not encrypt, or has its own block, never drops', () => {
    expect(migrateDropsEncryption(eff(), backend('local-disk', PLAIN))).toBe(false);
    expect(migrateDropsEncryption(bucketKeyEff(), backend('local-disk', PLAIN))).toBe(false);
    expect(migrateDropsEncryption(inheritedAesEff('h', 'k'), undefined)).toBe(false);
    expect(migrateDropsEncryption(null, backend('local-disk', PLAIN))).toBe(false);
  });
});

describe('migrateStartArgs', () => {
  const base = { bucket: 'releases', target: 'local-disk', targetGated: false, dropsEncryption: false, plaintextAck: false, deleteSource: false, mirror: false };

  test('the plain start sends no header', () => {
    expect(migrateStartArgs(base)).toEqual(['releases', 'local-disk', false, 'empty', undefined]);
  });

  test('a downgrade starts only with the acknowledgement, and then carries the bucket confirmation', () => {
    expect(migrateCanStart({ ...base, dropsEncryption: true })).toBe(false);
    expect(migrateStartArgs({ ...base, dropsEncryption: true })).toBeNull();
    const args = migrateStartArgs({ ...base, dropsEncryption: true, plaintextAck: true });
    expect(args).toEqual(['releases', 'local-disk', false, 'empty', { downgrades: ['releases'] }]);
    expect(confirmHeaderMap(args?.[4])).toEqual({ 'X-DGP-Confirm-Encryption-Downgrade': 'releases' });
  });

  test('no bucket, no target or a gated target: nothing to send', () => {
    expect(migrateStartArgs({ ...base, bucket: null })).toBeNull();
    expect(migrateStartArgs({ ...base, target: undefined })).toBeNull();
    expect(migrateStartArgs({ ...base, targetGated: true })).toBeNull();
  });

  test('options map to the wire', () => {
    expect(migrateStartArgs({ ...base, deleteSource: true, mirror: true })).toEqual(['releases', 'local-disk', true, 'mirror', undefined]);
  });
});
