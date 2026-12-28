// Source guard: every section write goes through applySection.ts, which takes the read that the body was built against.
import { readdirSync, readFileSync, statSync } from 'node:fs';
import { join, relative } from 'node:path';
import { expect, test } from 'vitest';

const SRC = join(__dirname, '..');
const ALLOWED = new Set(['adminApi/core.ts', 'applySection.ts']);

function sources(dir: string): string[] {
  return readdirSync(dir).flatMap((f) => {
    const p = join(dir, f);
    if (statSync(p).isDirectory()) return f === '__tests__' || f === 'test' ? [] : sources(p);
    return /\.tsx?$/.test(f) && !/\.test\.tsx?$/.test(f) ? [p] : [];
  });
}

/** Code that names the raw section write or dry run (comments aside). */
function namesRawWrite(text: string): boolean {
  const code = text.replace(/\/\*[\s\S]*?\*\//g, '').replace(/\/\/[^\n]*/g, '');
  return /\b(putSection|validateSection)\b/.test(code);
}

test('the guard sees a raw write and skips a comment', () => {
  expect(namesRawWrite("import { putSection } from './adminApi';")).toBe(true);
  expect(namesRawWrite('// on confirm the parent calls `putSection`')).toBe(false);
});

test('only applySection.ts sends a section write or dry run', () => {
  const off = sources(SRC)
    .map((p) => relative(SRC, p))
    .filter((p) => !ALLOWED.has(p) && namesRawWrite(readFileSync(join(SRC, p), 'utf8')));
  expect(off).toEqual([]);
});
