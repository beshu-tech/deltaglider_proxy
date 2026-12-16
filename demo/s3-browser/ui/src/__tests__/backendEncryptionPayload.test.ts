/** src/backendEncryptionPayload.ts */
import assert from 'node:assert/strict';
import { test } from 'vitest';
import {
  aesKeyPatch,
  buildClearLegacySectionBody,
  buildEncryptionSectionBody,
  buildOpaqueEtagSectionBody,
  encryptionKeyEnvVar,
} from '../backendEncryptionPayload';

// One entry per backend variant, as the storage section GET returns it
// (secrets redacted, so absent). Every field must survive an encryption
// edit on ANOTHER backend untouched.
const variants: Array<Record<string, unknown>> = [
  { name: 'local-disk', type: 'filesystem', path: '/srv/data' },
  {
    name: 'local-enc',
    type: 'filesystem',
    path: '/srv/enc',
    encryption: { mode: 'aes256-gcm-proxy', key_id: 'k-2026', legacy_key_id: 'k-2025' },
  },
  {
    name: 'hetzner-fsn1',
    type: 's3',
    endpoint: 'http://127.0.0.1:9000',
    region: 'eu-central-1',
    force_path_style: false,
    access_key_id: 'AKIAEXAMPLE',
    allow_local: true,
  },
  {
    name: 'aws-dr',
    type: 's3',
    region: 'us-east-1',
    force_path_style: true,
    access_key_id: '${env:AWS_DR_KEY}',
    encryption: { mode: 'sse-kms', kms_key_id: 'arn:aws:kms:us-east-1:1:key/a', bucket_key_enabled: false },
  },
  {
    name: 'aws-s3',
    type: 's3',
    region: 'us-east-1',
    encryption: { mode: 'sse-s3', legacy_key_id: 'old' },
  },
  { name: 'plain', type: 'filesystem', path: '/srv/p', encryption: { mode: 'none', legacy_key_id: 'x' } },
];

test('an encryption edit keeps every field of every other backend (all variants)', () => {
  const before = JSON.parse(JSON.stringify(variants));
  for (const target of variants) {
    const patch = { mode: 'sse-s3' };
    const got = buildEncryptionSectionBody(target.name as string, patch, { backends: variants });
    const list = got.backends as Array<Record<string, unknown>>;
    assert.equal(list.length, variants.length);
    list.forEach((entry, i) => {
      if (entry.name === target.name) {
        assert.deepEqual(entry, { ...variants[i], encryption: { mode: 'sse-s3' } });
      } else {
        assert.deepEqual(entry, variants[i], `backend ${entry.name} changed while editing ${target.name}`);
      }
    });
  }
  assert.deepEqual(variants, before, 'the input must not be mutated');
});

test('the target keeps its own non-encryption fields (allow_local, endpoint)', () => {
  const got = buildEncryptionSectionBody('hetzner-fsn1', { mode: 'none' }, { backends: variants });
  const entry = (got.backends as Array<Record<string, unknown>>).find((b) => b.name === 'hetzner-fsn1');
  assert.equal(entry?.allow_local, true);
  assert.equal(entry?.endpoint, 'http://127.0.0.1:9000');
  assert.equal(entry?.force_path_style, false);
});

test('no backends list is the built-in default backend', () => {
  const got = buildEncryptionSectionBody('default', { mode: 'aes256-gcm-proxy', key: 'k' }, {});
  assert.deepEqual(got, {
    backends: [
      { name: 'default', type: 'filesystem', path: './data', encryption: { mode: 'aes256-gcm-proxy', key: 'k' } },
    ],
  });
});

test('a named backend that the section does not have is an error, not a list without it', () => {
  assert.throws(() => buildEncryptionSectionBody('gone', { mode: 'none' }, { backends: variants }), /Reload/);
});

test('encryption-block field-inclusion truth table', () => {
  const encOf = (patch: Parameters<typeof buildEncryptionSectionBody>[1]) =>
    (buildEncryptionSectionBody('default', patch, {}).backends as Array<Record<string, unknown>>)[0].encryption;
  assert.deepEqual(encOf({ mode: 'none' }), { mode: 'none' });
  assert.deepEqual(
    encOf({ mode: 'sse-kms', kms_key_id: 'arn:x', bucket_key_enabled: true }),
    { mode: 'sse-kms', kms_key_id: 'arn:x', bucket_key_enabled: true },
  );
  // null-clears MUST pass through (they mean "drop it" to the server).
  assert.deepEqual(
    encOf({ mode: 'none', legacy_key: null, legacy_key_id: null }),
    { mode: 'none', legacy_key: null, legacy_key_id: null },
  );
});

test('a proxy-AES key patch on a proxy-AES backend names the retired key id', () => {
  // Explore finding 2: Rotate key sent only the new key, and the server
  // dropped the old one. The UI cannot know the old key (GET redacts it),
  // but it knows its id: send it as legacy_key_id so the intent is
  // explicit, and clear key_id so the new key gets its own id.
  assert.deepEqual(aesKeyPatch('NEW', { mode: 'aes256-gcm-proxy', key_id: 'old-id' }), {
    mode: 'aes256-gcm-proxy',
    key: 'NEW',
    key_id: null,
    legacy_key_id: 'old-id',
  });
  // Enabling from another mode: nothing to retire; the server converts
  // the plaintext history (#120), so the patch names no read policy.
  assert.deepEqual(aesKeyPatch('NEW', { mode: 'none' }), {
    mode: 'aes256-gcm-proxy',
    key: 'NEW',
  });
});

test('clearing the legacy key on the built-in default nulls only the legacy fields', () => {
  assert.deepEqual(buildClearLegacySectionBody('default', {}), {
    backends: [
      { name: 'default', type: 'filesystem', path: './data', encryption: { legacy_key: null, legacy_key_id: null } },
    ],
  });
});

test('clearing the legacy key on a named backend keeps its key_id and every sibling', () => {
  const body = buildClearLegacySectionBody('local-enc', { backends: variants }) as {
    backends: Array<Record<string, unknown>>;
  };
  assert.equal(body.backends.length, variants.length);
  const target = body.backends.find((b) => b.name === 'local-enc');
  assert.deepEqual(target, {
    name: 'local-enc',
    type: 'filesystem',
    path: '/srv/enc',
    // The explicit key_id stays: dropping it would change the id new objects carry.
    encryption: { mode: 'aes256-gcm-proxy', key_id: 'k-2026', legacy_key: null, legacy_key_id: null },
  });
  for (const v of variants.filter((b) => b.name !== 'local-enc')) {
    assert.deepEqual(body.backends.find((b) => b.name === v.name), v);
  }
  assert.throws(() => buildClearLegacySectionBody('gone', { backends: variants }), /Reload the page/);
});

// Mirrors backend_encryption_env_names (src/config/mod.rs): "default" uses the
// short name, others upper-case the name with '-' and '.' mapped to '_'.
test('encryptionKeyEnvVar matches the server env-var names', () => {
  assert.equal(encryptionKeyEnvVar('default'), 'DGP_ENCRYPTION_KEY');
  assert.equal(encryptionKeyEnvVar('hetzner-fsn1'), 'DGP_BACKEND_HETZNER_FSN1_ENCRYPTION_KEY');
  assert.equal(encryptionKeyEnvVar('aws.dr'), 'DGP_BACKEND_AWS_DR_ENCRYPTION_KEY');
});

// The builders share one target rule (`withBackendEncryption`):
// the section's own list (or the built-in default) with only the target's
// block changed; a missing name → an error; no input mutation.
type Build = (name: string, storage: { backends?: Array<Record<string, unknown>> }) => Record<string, unknown>;
const builders: Array<[string, Build]> = [
  ['encryption', (n, s) => buildEncryptionSectionBody(n, { mode: 'sse-s3' }, s)],
  ['clear legacy', (n, s) => buildClearLegacySectionBody(n, s)],
  ['opaque etag', (n, s) => buildOpaqueEtagSectionBody(n, true, s)],
];

test('every builder follows the same target rule', () => {
  for (const [label, build] of builders) {
    assert.deepEqual(Object.keys(build('default', {})), ['backends'], label);
    assert.throws(() => build('gone', { backends: variants }), /Reload the page/, label);
    // A non-default name with no list is a stale page.
    assert.throws(() => build('local-enc', {}), /Reload the page/, label);
    const before = JSON.parse(JSON.stringify(variants));
    const list = build('local-enc', { backends: variants }).backends as Array<Record<string, unknown>>;
    assert.equal(list.length, variants.length, label);
    list.forEach((entry, i) => {
      const rest = { ...entry, encryption: undefined };
      const wasRest = { ...variants[i], encryption: undefined };
      assert.deepEqual(rest, wasRest, `${label}: non-encryption fields of ${String(entry.name)}`);
      if (entry.name !== 'local-enc') assert.deepEqual(entry, variants[i], `${label}: sibling ${String(entry.name)}`);
    });
    assert.deepEqual(variants, before, `${label}: the input must not be mutated`);
  }
});

test('a_key_rotation_keeps_opaque_etag', () => {
  const storage = {
    backends: [
      {
        name: 'hetzner-fsn1',
        type: 's3',
        endpoint: 'http://127.0.0.1:9000',
        region: 'eu-central-1',
        encryption: {
          mode: 'aes256-gcm-proxy',
          key_id: 'k-2026',
          opaque_etag: true,
          previous_locations: ['old-bkt'],
        },
      },
    ],
  };
  const patch = aesKeyPatch('NEWKEY', { mode: 'aes256-gcm-proxy', key_id: 'k-2026' });
  const got = buildEncryptionSectionBody('hetzner-fsn1', patch, storage);
  const enc = (got.backends as Array<Record<string, unknown>>)[0].encryption;
  assert.deepEqual(enc, {
    mode: 'aes256-gcm-proxy',
    key: 'NEWKEY',
    key_id: null,
    legacy_key_id: 'k-2026',
    opaque_etag: true,
    previous_locations: ['old-bkt'],
  });
});

test('a_mode_change_drops_proxy_only_fields', () => {
  const storage = {
    backends: [
      {
        name: 'hetzner-fsn1',
        type: 's3',
        endpoint: 'http://127.0.0.1:9000',
        region: 'eu-central-1',
        encryption: {
          mode: 'aes256-gcm-proxy',
          key_id: 'k-2026',
          opaque_etag: true,
          previous_locations: ['old-bkt'],
        },
      },
    ],
  };
  for (const patch of [
    { mode: 'none' },
    { mode: 'sse-s3' },
    { mode: 'sse-kms', kms_key_id: 'arn:aws:kms:eu-central-1:1:key/a', bucket_key_enabled: true },
  ]) {
    const got = buildEncryptionSectionBody('hetzner-fsn1', patch, storage);
    const enc = (got.backends as Array<Record<string, unknown>>)[0].encryption as Record<string, unknown>;
    assert.equal('opaque_etag' in enc, false, `${patch.mode} must drop opaque_etag`);
    assert.equal('previous_locations' in enc, false, `${patch.mode} must drop previous_locations`);
  }
});

test('toggling opaque_etag keeps other encryption fields and omits when false', () => {
  const storage = {
    backends: [
      {
        name: 'hetzner-fsn1',
        type: 's3',
        encryption: { mode: 'aes256-gcm-proxy', key_id: 'k-2026' },
      },
    ],
  };
  const on = buildOpaqueEtagSectionBody('hetzner-fsn1', true, storage);
  assert.deepEqual((on.backends as Array<Record<string, unknown>>)[0].encryption, {
    mode: 'aes256-gcm-proxy',
    key_id: 'k-2026',
    opaque_etag: true,
  });
  const off = buildOpaqueEtagSectionBody('hetzner-fsn1', false, on as { backends: Array<Record<string, unknown>> });
  assert.deepEqual((off.backends as Array<Record<string, unknown>>)[0].encryption, {
    mode: 'aes256-gcm-proxy',
    key_id: 'k-2026',
  });
});
