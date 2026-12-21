// R7-16: a count of objects, entries, events or sessions reaches thousands: it is written through one formatter.
import { readdirSync, readFileSync } from 'node:fs';
import { join } from 'node:path';
import { expect, test } from 'vitest';
import { listCount, quantity } from '../utils';

const SRC = join(__dirname, '..');
// An interpolated count (a length, a *Count or *_count property, a done or total) directly before a plural noun.
const BARE = /\$\{[A-Za-z_][\w.?!]*(?:\.length|[cC]ount|_count|_done|\.done|\.total|\btotal)\}\s+(?:live |failed )?(?:objects|files|entries|events|requests|sessions|users|buckets|groups|deltas|rows|results|uploads|failures|runs|jobs|items|versions)\b/;

// A bare count followed by a noun that agrees with it: `${n} ${n === 1 ? 'object' : 'objects'}`.
const AGREED = /\$\{([A-Za-z_][\w.?!]*)\}\s+\$\{\1 === 1 \?/;

test('the guard sees a bare count before a plural noun', () => {
  expect(AGREED.test("`${row.usage.object_count} ${row.usage.object_count === 1 ? 'object' : 'objects'}`")).toBe(true);
  expect(BARE.test('`${row.usage.object_count} objects`')).toBe(true);
  expect(BARE.test('`${all.length} users`')).toBe(true);
  expect(BARE.test('`${n(row.usage.object_count)} objects`')).toBe(false);
  expect(BARE.test('`${count} objects`')).toBe(false);
});

test('no screen writes a count of objects, entries, events or sessions without the shared formatter', () => {
  const off = readdirSync(SRC, { recursive: true, encoding: 'utf8' })
    .filter((f) => /\.tsx?$/.test(f) && !f.includes('__tests__') && !f.startsWith('test'))
    .flatMap((f) => readFileSync(join(SRC, f), 'utf8').split('\n').map((l, i) => [`${f}:${i + 1}`, l] as const).filter(([, l]) => BARE.test(l) || AGREED.test(l)).map(([at]) => at));
  expect(off).toEqual([]);
});

test('the shared formatters group thousands and agree with the count', () => {
  expect(quantity(3317, 'object')).toBe('3,317 objects');
  expect(quantity(1, 'object')).toBe('1 object');
  expect(listCount(12, 3317, 'bucket')).toBe('12 of 3,317 buckets');
  expect(listCount(1, 1, 'entry', 'entries')).toBe('1 entry');
});
