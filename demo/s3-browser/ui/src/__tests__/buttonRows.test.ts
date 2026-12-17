import { readdirSync, readFileSync } from 'node:fs';
import { join } from 'node:path';
import { expect, test } from 'vitest';

// R3-29: a right-aligned row of buttons wraps; without it the last button leaves a 390 px screen.
test('every right-aligned Space of buttons wraps', () => {
  const dir = join(__dirname, '..', 'components');
  const bad = readdirSync(dir)
    .filter((f) => f.endsWith('.tsx'))
    .flatMap((f) => readFileSync(join(dir, f), 'utf8').split('\n').map((l, i) => ({ f, i: i + 1, l })))
    .filter(({ l }) => /<Space\b/.test(l) && /justifyContent: 'flex-end'/.test(l) && !/\bwrap\b/.test(l))
    .map(({ f, i }) => `${f}:${i}`);
  expect(bad).toEqual([]);
});
