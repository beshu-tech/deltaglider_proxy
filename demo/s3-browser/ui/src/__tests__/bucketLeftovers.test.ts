import { expect, test } from 'vitest';
import { leftoverCountText, leftoverSentence } from '../bucketLeftovers';

test('no stored settings: no sentence', () => {
  expect(leftoverSentence(undefined)).toBe('');
});

test('a quota and a route are listed, and the settings are said to stay', () => {
  const s = leftoverSentence({ quota_bytes: 2 * 1024 ** 3, backend: 'minio' });
  expect(s).toBe('Its settings stay (a quota of 2.0 GiB, the route to backend minio). A new bucket with this name gets them.');
  expect(s).not.toMatch(/public/i);
});

test('a public bucket: a new bucket with this name is public at once', () => {
  expect(leftoverSentence({ public: true })).toBe(
    'Its settings stay. A new bucket with this name gets them and is public at once: anyone can read it without credentials.',
  );
  expect(leftoverSentence({ public_prefixes: [''], quota_bytes: 1024 })).toContain('is public at once');
});

test('public prefixes are named', () => {
  const s = leftoverSentence({ public_prefixes: ['docs/', 'img/'] });
  expect(s).toContain('is public under docs/, img/ at once');
  expect(s).not.toContain('whole');
});

test('all defaults: the settings stay, nothing to list', () => {
  expect(leftoverSentence({})).toBe('Its settings stay. A new bucket with this name gets them.');
});

test('the own encryption of the bucket is named', () => {
  const s = leftoverSentence({ encryption: { mode: 'aes256-gcm-proxy' } } as never);
  expect(s).toContain('its own encryption key');
});

test('the classic list says how many names have settings and no bucket', () => {
  expect(leftoverCountText(0)).toBe('');
  expect(leftoverCountText(1)).toBe(' · 1 name has settings and no bucket');
  expect(leftoverCountText(3)).toBe(' · 3 names have settings and no bucket');
});
