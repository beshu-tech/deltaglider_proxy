// R7-1: one reload of the bucket totals after a write; a path that names a usage key itself can miss the census.
import { readdirSync, readFileSync } from 'node:fs';
import { join } from 'node:path';
import { expect, test } from 'vitest';

const SRC = join(__dirname, '..');
const OWN = join('queries', 'bucketScans.ts');

/** Every invalidation of a usage key in a source text. */
function usageInvalidations(source: string): string[] {
  return [...source.matchAll(/invalidateQueries\(\s*\{\s*queryKey:\s*qk\.(?:bucketUsage|folderUsage)\b/g)].map((m) => m[0]);
}

test('the guard sees a direct usage invalidation', () => {
  expect(usageInvalidations('void qc.invalidateQueries({ queryKey: qk.bucketUsage(b) });')).toHaveLength(1);
  expect(usageInvalidations('qc.invalidateQueries({ queryKey: qk.maintenance.bucket(b) })')).toEqual([]);
});

test('only invalidateBucketTotals reloads a bucket usage key after a write', () => {
  const off = readdirSync(SRC, { recursive: true, encoding: 'utf8' })
    .filter((f) => /\.tsx?$/.test(f) && !f.includes('__tests__') && f !== OWN)
    .filter((f) => usageInvalidations(readFileSync(join(SRC, f), 'utf8')).length > 0);
  expect(off).toEqual([]);
});
