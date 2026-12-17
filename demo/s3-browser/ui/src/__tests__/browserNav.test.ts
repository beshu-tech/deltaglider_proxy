import assert from 'node:assert/strict';
import { test } from 'vitest';
import { rowKeysFor, nextCursor, buildRows, sortRows, orderedRowKeys, sameKeyOrder, type SortState } from '../browserNav';
import type { S3Object } from '../types';
import { type RowKey, folderRowKey as F, objectRowKey as O } from '../rowKey';

// Test fixtures only ever need `key` (and `size`/`lastModified` where noted);
// the other S3Object fields are irrelevant to the pure row/cursor logic here.
const obj = (partial: Partial<S3Object> & { key: string }): S3Object => partial as S3Object;

test('rowKeysFor: folders first (prefixed), then object keys', () => {
  const folders = ['a/', 'b/'];
  const objects = [obj({ key: 'a/x.txt' }), obj({ key: 'a/y.txt' })];
  assert.deepEqual(
    rowKeysFor(folders, objects),
    [F('a/'), F('b/'), O('a/x.txt'), O('a/y.txt')],
    'folders (prefixed) precede object keys, in order',
  );
  assert.deepEqual(rowKeysFor([], []), [], 'empty in, empty out');
});

const folders = ['a/', 'b/'];
const objects = [obj({ key: 'a/x.txt' }), obj({ key: 'a/y.txt' })];
const keys = rowKeysFor(folders, objects); // 4 rows

test('nextCursor: empty list -> null', () => {
  assert.equal(nextCursor([], null, 1), null, 'empty list yields null');
  assert.equal(nextCursor([], O('x'), 1), null, 'empty list yields null even with a stale cursor');
});

test('nextCursor: first move from "no cursor"', () => {
  assert.equal(nextCursor(keys, null, 1), F('a/'), '↓ from nothing → first row');
  assert.equal(nextCursor(keys, null, -1), O('a/y.txt'), '↑ from nothing → last row');
});

test('nextCursor: stepping + clamping (no wraparound)', () => {
  assert.equal(nextCursor(keys, F('a/'), 1), F('b/'), '↓ advances one');
  assert.equal(nextCursor(keys, F('b/'), 1), O('a/x.txt'), '↓ crosses folder→object boundary');
  assert.equal(nextCursor(keys, F('a/'), -1), F('a/'), '↑ at top clamps (no wrap)');
  assert.equal(nextCursor(keys, O('a/y.txt'), 1), O('a/y.txt'), '↓ at bottom clamps (no wrap)');
  assert.equal(nextCursor(keys, O('a/x.txt'), -1), F('b/'), '↑ crosses object→folder boundary');
});

test('nextCursor: Home / End', () => {
  assert.equal(nextCursor(keys, O('a/x.txt'), 'first'), F('a/'), 'Home → first row');
  assert.equal(nextCursor(keys, F('a/'), 'last'), O('a/y.txt'), 'End → last row');
});

test('nextCursor: stale cursor (key no longer present) behaves like "no cursor"', () => {
  assert.equal(nextCursor(keys, O('gone'), 1), F('a/'), 'stale cursor + ↓ → first row');
  assert.equal(nextCursor(keys, O('gone'), -1), O('a/y.txt'), 'stale cursor + ↑ → last row');
});

test('sortRows: ONE ordering shared by Table, enrichment, cursor, keyboard', () => {
  // Regression (SORTED-TABLE-WRONG-ROWS): AntD sorted internally while enrichment,
  // the cursor page and ↑/↓ walked the UNSORTED array, so a sorted table HEADed
  // and navigated the wrong rows. sortRows must reproduce AntD's order exactly:
  // stable sort, `descend` negates the comparator (ties keep their order).
  const rows = buildRows(
    ['p/b10/', 'p/b2/'],
    [
      obj({ key: 'p/a.txt', size: 300, lastModified: '2026-01-02T00:00:00Z' }),
      obj({ key: 'p/c.txt', size: 5, lastModified: '2026-01-01T00:00:00Z' }),
      obj({ key: 'p/b3', size: 0, lastModified: '2026-01-03T00:00:00Z' }),
    ],
    'p/',
  );
  const keysOf = (rs: { rowKey: RowKey }[]) => rs.map((r) => r.rowKey);
  const noSize = () => 0;
  assert.deepEqual(
    keysOf(rows),
    rowKeysFor(['p/b10/', 'p/b2/'], [obj({ key: 'p/a.txt' }), obj({ key: 'p/c.txt' }), obj({ key: 'p/b3' })]),
  );
  assert.equal(rows[0].name, 'b2/', 'names are relative to the prefix, in natural order');
  assert.deepEqual(
    buildRows(['p/1.610.0/', 'p/1.62.0/'], [], 'p/').map((r) => r.name),
    ['1.62.0/', '1.610.0/'],
    'the default order is natural, not S3 byte order',
  );
  assert.equal(sortRows(rows, null, noSize), rows, 'no sort → the unsorted rows, untouched');

  // AntD's reference behaviour, computed independently.
  const antd = (rs: typeof rows, cmp: (a: (typeof rows)[number], b: (typeof rows)[number]) => number, order: 'ascend' | 'descend') =>
    rs.slice().sort((x, y) => {
      const c = cmp(x, y);
      return c !== 0 ? (order === 'ascend' ? c : -c) : 0;
    });
  const numeric = (x: string, y: string) => x.localeCompare(y, undefined, { numeric: true, sensitivity: 'base' });

  // name: numeric-aware, folders interleave with files.
  assert.deepEqual(
    keysOf(sortRows(rows, { column: 'name', order: 'ascend' }, noSize)),
    [O('p/a.txt'), F('p/b2/'), O('p/b3'), F('p/b10/'), O('p/c.txt')],
  );
  assert.deepEqual(
    keysOf(sortRows(rows, { column: 'name', order: 'descend' }, noSize)),
    keysOf(antd(rows, (x, y) => numeric(x.name, y.name), 'descend')),
  );
  // size: unscanned folders are 0 and tie with a 0-byte file — ties keep order
  // in BOTH directions (AntD negates, it does not reverse).
  assert.deepEqual(
    keysOf(sortRows(rows, { column: 'size', order: 'ascend' }, noSize)),
    [F('p/b2/'), F('p/b10/'), O('p/b3'), O('p/c.txt'), O('p/a.txt')],
  );
  assert.deepEqual(
    keysOf(sortRows(rows, { column: 'size', order: 'descend' }, noSize)),
    [O('p/a.txt'), O('p/c.txt'), F('p/b2/'), F('p/b10/'), O('p/b3')],
  );
  // size: a scanned folder size is used.
  assert.deepEqual(
    keysOf(sortRows(rows, { column: 'size', order: 'descend' }, (f) => (f === 'p/b2/' ? 1000 : 0))),
    [F('p/b2/'), O('p/a.txt'), O('p/c.txt'), F('p/b10/'), O('p/b3')],
  );
  // modified: folders have no timestamp → first ascending, last descending.
  assert.deepEqual(
    keysOf(sortRows(rows, { column: 'modified', order: 'ascend' }, noSize)),
    [F('p/b2/'), F('p/b10/'), O('p/c.txt'), O('p/a.txt'), O('p/b3')],
  );
  assert.deepEqual(
    keysOf(sortRows(rows, { column: 'modified', order: 'descend' }, noSize)),
    [O('p/b3'), O('p/a.txt'), O('p/c.txt'), F('p/b2/'), F('p/b10/')],
  );
  // Keyboard ↓ walks the SORTED order.
  const sortedKeys = keysOf(sortRows(rows, { column: 'size', order: 'descend' } satisfies SortState, noSize));
  assert.equal(nextCursor(sortedKeys, O('p/a.txt'), 1), O('p/c.txt'), '↓ follows the sorted order');
});

test('sameKeyOrder: an equal report must not replace the stored order', () => {
  assert.equal(sameKeyOrder(null, []), false, 'first report is always stored');
  assert.equal(sameKeyOrder([O('a'), O('b')], [O('a'), O('b')]), true);
  assert.equal(sameKeyOrder([O('a'), O('b')], [O('b'), O('a')]), false);
  assert.equal(sameKeyOrder([O('a')], [O('a'), O('b')]), false);
});

test('orderedRowKeys: reported table order, or the unsorted fallback', () => {
  const rows = buildRows(
    ['p/b10/', 'p/b2/'],
    [
      obj({ key: 'p/a.txt', size: 300, lastModified: '2026-01-02T00:00:00Z' }),
      obj({ key: 'p/c.txt', size: 5, lastModified: '2026-01-01T00:00:00Z' }),
      obj({ key: 'p/b3', size: 0, lastModified: '2026-01-03T00:00:00Z' }),
    ],
    'p/',
  );
  const noSize = () => 0;
  const base = rows.map((r) => r.rowKey);
  const sortedKeys = sortRows(rows, { column: 'size', order: 'descend' }, noSize).map((r) => r.rowKey);
  assert.deepEqual(orderedRowKeys(base, null), base, 'nothing reported → unsorted');
  assert.deepEqual(orderedRowKeys(base, sortedKeys), sortedKeys, 'reported permutation wins');
  assert.deepEqual(orderedRowKeys(base, sortedKeys.slice(1)), base, 'stale (shorter) report → unsorted');
  assert.deepEqual(
    orderedRowKeys(base, [...sortedKeys.slice(1), O('gone')]),
    base,
    'stale report naming a missing row → unsorted',
  );
});
