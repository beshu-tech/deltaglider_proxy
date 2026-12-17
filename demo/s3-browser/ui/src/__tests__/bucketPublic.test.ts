/** src/bucketPublic.ts: the public marker of the browser (B53). */
import assert from 'node:assert/strict';
import { test } from 'vitest';
import { publicMarkerAt, publicScope, publicScopeText } from '../bucketPublic';

const cfg = (p: Record<string, { public?: boolean; public_prefixes?: string[] }>) => ({ bucket_policies: p });

test('the whole bucket: public: true or an empty prefix', () => {
  assert.deepEqual(publicScope(cfg({ media: { public: true } }), 'media'), { whole: true });
  assert.deepEqual(publicScope(cfg({ media: { public_prefixes: [''] } }), 'media'), { whole: true });
  // Policy keys are lower-case.
  assert.deepEqual(publicScope(cfg({ media: { public_prefixes: [''] } }), 'Media'), { whole: true });
});

test('some prefixes, none, or unknown config', () => {
  assert.deepEqual(publicScope(cfg({ downloads: { public_prefixes: ['pub/'] } }), 'downloads'), { whole: false, prefixes: ['pub/'] });
  assert.equal(publicScope(cfg({ releases: { public_prefixes: [] } }), 'releases'), null);
  assert.equal(publicScope(cfg({}), 'releases'), null);
  assert.equal(publicScope(undefined, 'releases'), null);
  assert.match(publicScopeText({ whole: false, prefixes: ['pub/', 'docs/'] }), /under pub\/, docs\//);
});

// UX harvest C26: the header marker describes the folder, not the bucket.
test('publicMarkerAt: public folder, private folder, parent of a public folder, bucket root', () => {
  const scope = { whole: false as const, prefixes: ['builds/'] };
  assert.equal(publicMarkerAt(scope, '')?.label, 'Partly public');
  assert.equal(publicMarkerAt(scope, 'builds/')?.label, 'Public folder');
  assert.equal(publicMarkerAt(scope, 'builds/v2/')?.label, 'Public folder');
  assert.equal(publicMarkerAt(scope, 'qa-many/'), null);
  assert.equal(publicMarkerAt({ whole: false, prefixes: ['a/b/'] }, 'a/')?.label, 'Partly public');
  assert.equal(publicMarkerAt({ whole: true }, 'qa-many/')?.label, 'Public');
});

// R2-04: the review of a change that opens a bucket says so in plain words.
test('public turned on, or a prefix added, is a warning; turned off or unchanged is not', async () => {
  const { publicAccessWarnings } = await import('../bucketPublic');
  assert.deepEqual(publicAccessWarnings([{ path: 'buckets.backup-hz.public', before: undefined, after: true }]), [
    'Anyone on the internet can read and list every object in the bucket backup-hz, with no credentials.',
  ]);
  assert.deepEqual(publicAccessWarnings([{ path: 'buckets.my.data.public', before: false, after: true }]).length, 1);
  assert.deepEqual(publicAccessWarnings([{ path: 'buckets.a.public', before: true, after: false }]), []);
  assert.deepEqual(publicAccessWarnings([{ path: 'buckets.a.public_prefixes', before: ['x/'], after: ['x/', 'pub/'] }]), [
    'Anyone on the internet can read and list the objects under pub/ in the bucket a, with no credentials.',
  ]);
  assert.equal(publicAccessWarnings([{ path: 'buckets.a.public_prefixes', before: [], after: [''] }]).length, 1);
  assert.deepEqual(publicAccessWarnings([{ path: 'buckets.a.quota_bytes', before: 1, after: 2 }]), []);
});
