import assert from 'node:assert/strict';
import { test } from 'vitest';
import { bucketMergeSpec, bucketRowEdited, policyToRow, type BucketPolicyRow } from '../components/bucketPolicyPayload';
import { threeWay } from '../draftMerge';

// Staged bucket rows merge onto a new read per bucket and per field:
// an untouched bucket takes the server's row, an edited field keeps the user's value.

type PolicyGet = Parameters<typeof policyToRow>[1];
const row = (name: string, p: PolicyGet): BucketPolicyRow => policyToRow(name, p);
const GiB = 2 ** 30;

const before = [row('releases', { quota_bytes: 10 }), row('media', { public: true } as PolicyGet)];
const next = [
  row('db-archive', { backend: 'hetzner-fsn1', encryption: { mode: 'aes256-gcm-proxy', key_id: 'k1' } } as PolicyGet),
  row('releases', { quota_bytes: 10 }),
  row('media', { public: true } as PolicyGet),
];
const names = (rows: BucketPolicyRow[]) => rows.map((r) => r.name);

test('with no staged edits the merge is the server value', () => {
  const out = threeWay(before, before, next, bucketMergeSpec);
  assert.deepEqual(names(out.merged), ['releases', 'media', 'db-archive']);
  assert.deepEqual(out.conflicts, []);
});

test('an edited bucket keeps its edit; a bucket only the server added is kept', () => {
  const mine = [{ ...before[0], quota_bytes: 20 }, before[1]];
  const out = threeWay(mine, before, next, bucketMergeSpec);
  assert.deepEqual(names(out.merged), ['releases', 'media', 'db-archive']);
  assert.equal(out.merged[0].quota_bytes, 20);
  assert.deepEqual(out.conflicts, []);
});

test('a row the user removed stays removed; a draft stays', () => {
  const draft = { ...before[0], _id: 'd', name: '' };
  const out = threeWay([before[0], draft], before, next, bucketMergeSpec);
  assert.deepEqual(names(out.merged), ['releases', '', 'db-archive']);
});

test('bk9: a field the other tab changed survives an edit of another field', () => {
  const base = [row('r44-b', { quota_bytes: 8 * GiB })];
  const server = [row('r44-b', { quota_bytes: 9 * GiB })];
  const mine = [{ ...base[0], compression: false }];
  const out = threeWay(mine, base, server, bucketMergeSpec);
  assert.equal(out.merged[0].quota_bytes, 9 * GiB);
  assert.equal(out.merged[0].compression, false);
  assert.deepEqual(out.conflicts, []);
});

test('bk9: a quota both tabs changed is a conflict that names both values', () => {
  const base = [row('r44-b', { quota_bytes: 8 * GiB })];
  const server = [row('r44-b', { quota_bytes: 9 * GiB })];
  const mine = [{ ...base[0], quota_bytes: 7 * GiB }];
  const out = threeWay(mine, base, server, bucketMergeSpec);
  assert.equal(out.conflicts.length, 1);
  assert.match(out.conflicts[0].text, /Bucket r44-b · .*: on the server now 9 GiB, your value 7 GiB/);
  assert.equal(threeWay(mine, base, server, bucketMergeSpec, 'server').merged[0].quota_bytes, 9 * GiB);
});

test('bucketRowEdited compares settings, not the client id', () => {
  assert.equal(bucketRowEdited([{ ...before[0], _id: 'other' }], before, 'releases'), false);
  assert.equal(bucketRowEdited([{ ...before[0], quota_bytes: 1 }], before, 'releases'), true);
  assert.equal(bucketRowEdited([], before, 'releases'), true);
  assert.equal(bucketRowEdited([], before, 'downloads'), false);
});
