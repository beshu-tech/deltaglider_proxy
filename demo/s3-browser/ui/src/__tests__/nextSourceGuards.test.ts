// Source guards of src/next: one source of truth with the classic interface.
import { readdirSync, readFileSync } from 'node:fs';
import { join } from 'node:path';
import { expect, test } from 'vitest';

const NEXT = join(__dirname, '..', 'next');

/** Every s3:prefix write in a source text that does not go through serializeRowsArray. */
function prefixWritesOutsideRowModel(source: string): string[] {
  const off: string[] = [];
  for (const m of source.matchAll(/setCondition(Array|Value)\(([^;]*?'s3:prefix'[^;]*?)\)\)?;?/g)) {
    if (m[1] === 'Value' || !m[2].includes('serializeRowsArray(')) off.push(m[0]);
  }
  return off;
}

test('the guard catches a text-split s3:prefix write', () => {
  expect(prefixWritesOutsideRowModel("setConditions((c) => setConditionArray(c, 'StringLike', 's3:prefix', splitList(v)));")).toHaveLength(1);
  expect(prefixWritesOutsideRowModel("setConditionValue(c, 'StringLike', 's3:prefix', v)")).toHaveLength(1);
  expect(prefixWritesOutsideRowModel("setConditionArray(c, 'StringLike', 's3:prefix', serializeRowsArray(rows, root))")).toEqual([]);
});

test('src/next writes s3:prefix only through serializeRowsArray', () => {
  const off = readdirSync(NEXT)
    .filter((f) => /\.tsx?$/.test(f))
    .flatMap((f) => prefixWritesOutsideRowModel(readFileSync(join(NEXT, f), 'utf8')).map((hit) => `${f}: ${hit}`));
  expect(off).toEqual([]);
});

test('src/next names a user preset only through userPresets.ts', () => {
  const off = readdirSync(NEXT)
    .filter((f) => /\.tsx?$/.test(f))
    .filter((f) => /['"]Read only['"]/.test(readFileSync(join(NEXT, f), 'utf8')));
  expect(off).toEqual([]);
});
