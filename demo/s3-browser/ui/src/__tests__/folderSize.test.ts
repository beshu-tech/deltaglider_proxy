import assert from 'node:assert/strict';
import { test } from 'vitest';
import { folderSizeBound, folderSizeText, folderSizeTitle } from '../folderSize';

test('folderSizeBound: an estimated scan is "about", else exact', () => {
  assert.equal(folderSizeBound({}), 'exact');
  assert.equal(folderSizeBound({ estimated: false }), 'exact');
  assert.equal(folderSizeBound({ estimated: true }), 'about');
});

test('folderSizeText: bound prefix', () => {
  assert.equal(folderSizeText('3.0 MiB', 'exact'), '3.0 MiB');
  assert.equal(folderSizeText('3.0 MiB', 'about'), '≈ 3.0 MiB');
});

test('folderSizeTitle: hover text wording and the age of the scan', () => {
  assert.match(folderSizeTitle(1, 'exact'), /^1 file\. Original size/);
  assert.match(folderSizeTitle(2, 'about'), /^2 files\. About this size/);
  assert.doesNotMatch(folderSizeTitle(2, 'exact'), /Scanned/);
  const now = Date.parse('2026-12-01T01:00:00Z');
  assert.match(folderSizeTitle(2, 'exact', '2026-12-01T00:00:00Z', now), /Scanned 1h\u00A0ago\.$/);
});
