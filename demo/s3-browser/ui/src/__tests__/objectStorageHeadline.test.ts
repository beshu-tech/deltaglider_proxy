/** src/deltaSummary.ts objectStorageHeadline: the inspector's storage card (B9). */
import assert from 'node:assert/strict';
import { test } from 'vitest';
import { objectStorageHeadline, storageChip } from '../deltaSummary';

test('the baseline is "Stored whole", never "0.0%", and its chip is the list word "Delta"', () => {
  const h = objectStorageHeadline({ storageType: 'delta', isBaseline: true, savingsPct: 0, savedBytesText: '0 B' });
  assert.deepEqual(h, {
    kind: 'baseline',
    title: 'Stored whole',
    detail: "Reference for this folder's deltas",
    chip: 'Delta',
  });
});

test('a delta shows its savings and the Delta chip', () => {
  const h = objectStorageHeadline({ storageType: 'delta', isBaseline: false, savingsPct: 98.25, savedBytesText: '1.8 MiB' });
  assert.deepEqual(h, { kind: 'savings', title: '98.3%', detail: '1.8 MiB saved', chip: 'Delta' });
  assert.equal(objectStorageHeadline({ storageType: undefined, isBaseline: false, savingsPct: 0, savedBytesText: '0 B' }).chip, 'Original');
});

// R7-22: one chip rule for every surface; a listing cannot tell the baseline on an S3 backend, so no surface names it.
test('storageChip: the storage form only, one word per form', () => {
  assert.deepEqual(
    [storageChip('delta'), storageChip('passthrough'), storageChip('reference'), storageChip(undefined)].map((c) => [c.label, c.tone]),
    [['Delta', 'type'], ['Original', 'type'], ['Reference', 'type'], ['—', 'neutral']],
  );
});
