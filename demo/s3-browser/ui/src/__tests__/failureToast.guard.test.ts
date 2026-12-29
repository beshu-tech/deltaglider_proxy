/** R50-6: a toast with the text of a failure is made by `failureToast`, so it stays until closed. */
import { readdirSync, readFileSync } from 'node:fs';
import { join, relative } from 'node:path';
import { expect, test } from 'vitest';

const SRC = join(import.meta.dirname, '..');
const BARE = /\btoast\(\s*\{\s*title:\s*failure(Sentence|Text)\b|^\s*title:\s*failure(Sentence|Text)\(/m;

test('no toast takes the text of a failure without failureToast', () => {
  const bare = readdirSync(SRC, { recursive: true, encoding: 'utf8' })
    .filter((f) => /\.tsx?$/.test(f) && !f.startsWith('__tests__'))
    .filter((f) => BARE.test(readFileSync(join(SRC, f), 'utf8')))
    .map((f) => relative('.', f));
  expect(bare).toEqual([]);
});
