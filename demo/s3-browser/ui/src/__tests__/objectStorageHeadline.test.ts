/** src/deltaSummary.ts objectStorageHeadline: the inspector's storage card (B9). */
import assert from 'node:assert/strict';
import { test } from 'vitest';
import { objectStorageHeadline, storageChip, storageSentence } from '../deltaSummary';

test('the baseline has no savings headline: a plain size view', () => {
  assert.deepEqual(objectStorageHeadline({ storageType: 'delta', isBaseline: true, savingsPct: 0, savedBytesText: '0 B' }), { kind: 'size' });
});

test('a delta shows its savings', () => {
  const h = objectStorageHeadline({ storageType: 'delta', isBaseline: false, savingsPct: 98.25, savedBytesText: '1.8 MiB' });
  assert.deepEqual(h, { kind: 'savings', title: '98.3%', detail: '1.8 MiB saved' });
});

// R8-12: one sentence for both inspectors; "baseline" appears only there.
test('storageSentence: only a delta has one; the baseline gets its own', () => {
  assert.equal(storageSentence('delta', true), 'Later versions in this folder are stored as deltas against this file');
  assert.equal(storageSentence('delta', false), 'Stored as a delta against this folder’s baseline');
  assert.equal(storageSentence('passthrough', false), null);
  assert.equal(storageSentence(undefined, false), null);
});

// R7-22: one chip rule for every surface; a listing cannot tell the baseline on an S3 backend, so no surface names it.
test('storageChip: the storage form only, one word per form', () => {
  assert.deepEqual(
    [storageChip('delta'), storageChip('passthrough'), storageChip('reference'), storageChip(undefined)].map((c) => [c.label, c.tone]),
    [['Delta', 'type'], ['Original', 'type'], ['Reference', 'type'], ['—', 'neutral']],
  );
});
