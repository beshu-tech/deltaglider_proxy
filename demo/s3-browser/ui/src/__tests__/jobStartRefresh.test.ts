/**
 * Source guard: a component that starts a one-off job refreshes EVERY jobs
 * query (`qk.jobs.all()`), so the Jobs page shows the new run at once.
 */
import { readdirSync, readFileSync } from 'node:fs';
import { join, relative } from 'node:path';
import { expect, test } from 'vitest';

const SRC = join(__dirname, '..');
const STARTERS = /\b(startReencrypt|startBackfillMetadata|createMigrateJob)\(/;

function files(dir: string): string[] {
  return readdirSync(dir, { withFileTypes: true }).flatMap((e) => {
    const p = join(dir, e.name);
    if (e.isDirectory()) return ['__tests__', 'test', 'adminApi'].includes(e.name) ? [] : files(p);
    return /\.tsx?$/.test(e.name) && !/\.test\.tsx?$/.test(e.name) ? [p] : [];
  });
}

test('a component that starts a job invalidates every jobs query', () => {
  const starters = files(SRC).filter((p) => STARTERS.test(readFileSync(p, 'utf8')));
  expect(starters.length).toBeGreaterThanOrEqual(4);
  const missing = starters
    .filter((p) => !readFileSync(p, 'utf8').includes('invalidateQueries({ queryKey: qk.jobs.all() })'))
    .map((p) => relative(SRC, p));
  expect(missing).toEqual([]);
});
