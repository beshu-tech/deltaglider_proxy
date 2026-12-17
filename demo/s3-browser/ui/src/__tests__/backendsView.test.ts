import { describe, expect, test } from 'vitest';
import type { BackendInfo } from '../adminApi';
import {
  atomicWritesWords,
  backendNameError,
  backendSubtitle,
  bucketsByBackend,
  connectionErrors,
  connectionOf,
  connectionSectionBody,
  encryptionWords,
  nameList,
  reachability,
  removeBlockedReason,
} from '../next/backendsView';

const S3: BackendInfo = {
  name: 'hetzner-fsn1',
  backend_type: 's3',
  path: null,
  endpoint: 'https://fsn1.example',
  region: 'fsn1',
  force_path_style: true,
  has_credentials: true,
  access_key_id: 'AK1',
  encryption: { mode: 'none', has_key: false, shim_active: false },
};

describe('backendsView', () => {
  test('reachability: words and a tone for every probe verdict; no probe is not known', () => {
    expect(reachability(undefined)).toEqual({ tone: 'neutral', label: 'Not checked' });
    expect(reachability({ status: 'healthy', probed_at: 1 })).toEqual({ tone: 'ok', label: 'Reachable' });
    expect(reachability({ status: 'erroring', probed_at: 1, detail: 'x' }).tone).toBe('warn');
    expect(reachability({ status: 'unreachable', probed_at: 1, detail: 'x' })).toEqual({ tone: 'bad', label: 'Unreachable' });
    expect(reachability({ status: 'auth-rejected', probed_at: 1, detail: 'x' }).label).toBe('Credentials rejected');
  });

  test('the row subtitle: default, type, buckets (left out while unknown), encryption', () => {
    expect(backendSubtitle(S3, 2, true)).toBe('Default · S3-compatible · 2 buckets · not encrypted');
    expect(backendSubtitle({ ...S3, backend_type: 'filesystem' }, 1, false)).toBe('Local filesystem · 1 bucket · not encrypted');
    expect(backendSubtitle({ ...S3, encryption: { mode: 'aes256-gcm-proxy', has_key: true, shim_active: false } }, null, false)).toBe(
      'S3-compatible · encrypted with a proxy key',
    );
    expect(backendSubtitle(S3, 1, false, 1)).toBe('S3-compatible · 1 bucket · not encrypted · 1 bucket has own encryption');
    expect(backendSubtitle(S3, 3, false, 2)).toBe('S3-compatible · 3 buckets · not encrypted · 2 buckets have own encryption');
    expect(encryptionWords({ mode: 'aes256-gcm-proxy', has_key: false, shim_active: false })).toBe('Proxy key missing');
  });

  test('buckets by backend come from the server’s resolution; long name lists are cut', () => {
    expect(bucketsByBackend([{ name: 'a', backend_name: 'x' }, { name: 'b', backend_name: 'x' }, { name: 'c', backend_name: null }])).toEqual({ x: ['a', 'b'] });
    expect(nameList(['a', 'b'])).toBe('a, b');
    expect(nameList(['a', 'b', 'c', 'd', 'e'])).toBe('a, b, c and 2 more');
  });

  test('remove is blocked for the only backend, the default, and a backend that stores buckets', () => {
    expect(removeBlockedReason({ isDefault: false, buckets: 0, backends: 1 })).toMatch(/at least one backend/);
    expect(removeBlockedReason({ isDefault: true, buckets: 0, backends: 2 })).toMatch(/default backend/);
    expect(removeBlockedReason({ isDefault: false, buckets: 2, backends: 2 })).toBe('2 buckets are stored here. Move them to a different backend before you remove this one');
    expect(removeBlockedReason({ isDefault: false, buckets: 0, backends: 2 })).toBeNull();
  });

  test('atomic writes: words for each verdict, none when not judged', () => {
    expect(atomicWritesWords(undefined)).toBeNull();
    expect(atomicWritesWords({ verdict: 'cas-verified', via: 'probe' })?.tone).toBe('ok');
    expect(atomicWritesWords({ verdict: 'non-cas' })?.label).toBe('Not supported');
    expect(atomicWritesWords({ verdict: 'unknown', reason: 'x' })?.tone).toBe('neutral');
  });

  test('a connection with the stored key id may keep the secret; a new key id needs its secret', () => {
    const c = connectionOf(S3);
    expect(c).toEqual({ endpoint: 'https://fsn1.example', region: 'fsn1', forcePathStyle: true, accessKeyId: 'AK1', secretAccessKey: '' });
    expect(connectionErrors(c, 'AK1')).toEqual({});
    expect(connectionErrors({ ...c, accessKeyId: 'AK2' }, 'AK1')).toEqual({ secretAccessKey: 'A new access key ID needs its secret access key' });
    expect(connectionErrors({ ...c, accessKeyId: 'AK2', secretAccessKey: 's' }, 'AK1')).toEqual({});
    expect(connectionErrors({ ...c, endpoint: 'fsn1.example', region: ' ' }, 'AK1')).toEqual({
      endpoint: 'Enter a URL that starts with https:// or http://',
      region: 'Enter a region',
    });
  });

  test('the connection write keeps every other entry and field; an empty secret is left out', () => {
    const other = { name: 'local-disk', type: 'filesystem', path: '/data' };
    const target = { name: 'hetzner-fsn1', type: 's3', endpoint: 'https://old', region: 'old', access_key_id: 'AK1', secret_access_key: null, allow_local: false, encryption: { mode: 'none' } };
    const kept = connectionSectionBody('hetzner-fsn1', { backends: [other, target] }, { ...connectionOf(S3), region: 'nbg1' });
    expect(kept.backends[0]).toBe(other);
    expect(kept.backends[1]).toEqual({
      name: 'hetzner-fsn1',
      type: 's3',
      endpoint: 'https://fsn1.example',
      region: 'nbg1',
      force_path_style: true,
      access_key_id: 'AK1',
      allow_local: false,
      encryption: { mode: 'none' },
    });
    const rotated = connectionSectionBody('hetzner-fsn1', { backends: [target] }, { ...connectionOf(S3), endpoint: '', secretAccessKey: 's3cret' });
    expect(rotated.backends[0]).toMatchObject({ endpoint: null, secret_access_key: 's3cret' });
    expect(() => connectionSectionBody('gone', { backends: [target] }, connectionOf(S3))).toThrow(/not in the storage configuration/);
    expect(() => connectionSectionBody('local-disk', { backends: [other] }, connectionOf(S3))).toThrow(/not an S3 backend/);
  });

  test('a new backend name: required, simple characters, not taken', () => {
    expect(backendNameError(' ', [])).toBe('Enter a name');
    expect(backendNameError('a b', [])).toMatch(/letters, digits/);
    expect(backendNameError('aws-dr', ['aws-dr'])).toBe('A backend named “aws-dr” exists');
    expect(backendNameError('aws-dr', [])).toBeUndefined();
  });
});
