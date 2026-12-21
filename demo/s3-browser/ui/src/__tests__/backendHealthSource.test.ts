// One source of "a backend does not answer": a page asks useDownBackends and never judges a health entry itself.
import { readdirSync, readFileSync } from 'node:fs';
import { join } from 'node:path';
import { expect, test } from 'vitest';

const SRC = join(__dirname, '..');
const sources = readdirSync(SRC, { recursive: true, encoding: 'utf8' })
  .filter((f) => /\.tsx?$/.test(f) && !f.includes('__tests__') && !f.startsWith(`test${'/'}`))
  .map((f) => ({ file: f, text: readFileSync(join(SRC, f), 'utf8') }));

/** Files that may name a health status: the types, the one rule, the labels of the Backends pages, the error words. */
const STATUS_LITERALS = ['adminApi/core.ts', 'backendFacts.ts', 'backendHealth.ts', 'components/BackendsPanel.tsx', 'next/BackendsPage.tsx', 'next/backendsView.ts', 'next/objectsView.ts', 'plainError.ts'];
/** Files that may ask "does this health entry close the backend?" for one backend: the rule and the two backend pickers. */
const GATE_CALLS = ['backendFacts.ts', 'backendHealth.ts', 'components/MigrateBucketModal.tsx', 'migratePlan.ts'];

const offenders = (pattern: RegExp, allowed: string[]) => sources.filter((s) => pattern.test(s.text) && !allowed.includes(s.file)).map((s) => s.file);

test('only the health rule, the types and the Backends pages name a health status', () => {
  expect(offenders(/['"](unreachable|auth-rejected)['"]/, STATUS_LITERALS)).toEqual([]);
});

test('only the health rule and the backend pickers call isGated', () => {
  expect(offenders(/\bisGated\(/, GATE_CALLS)).toEqual([]);
});

test('the guard sees a page that judges a health entry', () => {
  expect(/['"](unreachable|auth-rejected)['"]/.test("if (b.health?.status === 'unreachable') return;")).toBe(true);
  expect(/\bisGated\(/.test('const down = isGated(b.health);')).toBe(true);
});
