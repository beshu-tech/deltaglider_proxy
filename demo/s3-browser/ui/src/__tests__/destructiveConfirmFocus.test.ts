// R1-03: a red confirm must not take Enter. Every Modal.confirm with a danger OK button focuses Cancel.
import { readdirSync, readFileSync, statSync } from 'node:fs';
import { join } from 'node:path';
import { expect, test } from 'vitest';

const walk = (dir: string): string[] =>
  readdirSync(dir).flatMap((n) => {
    const p = join(dir, n);
    if (n === '__tests__' || n === 'test') return [];
    return statSync(p).isDirectory() ? walk(p) : /\.tsx?$/.test(n) ? [p] : [];
  });

test('no danger Modal.confirm leaves the initial focus on its red button', () => {
  const bad: string[] = [];
  for (const file of walk(join(__dirname, '..'))) {
    const text = readFileSync(file, 'utf8');
    for (const m of text.matchAll(/Modal\.confirm\(\{/g)) {
      const block = text.slice(m.index, text.indexOf('\n    });', m.index) + 1 || m.index + 1500);
      if (/okButtonProps[^}]*danger/.test(block) && !/autoFocusButton/.test(block)) bad.push(file);
    }
  }
  expect(bad).toEqual([]);
});
