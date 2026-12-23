// R18-7: a failure goes to the page through `failureSentence`, which keeps the period of a whole admin sentence and of several sentences.
import { readdirSync, readFileSync, statSync } from 'node:fs';
import { join } from 'node:path';
import { expect, test } from 'vitest';

function sources(dir: string): string[] {
  return readdirSync(dir).flatMap((n) => {
    const p = join(dir, n);
    if (statSync(p).isDirectory()) return n === '__tests__' ? [] : sources(p);
    return /\.tsx?$/.test(n) ? [p] : [];
  });
}

test('no page strips the period of a failure by hand', () => {
  const root = join(__dirname, '..');
  const hits = sources(root).filter((f) => readFileSync(f, 'utf8').includes('fieldSentence(failureText('));
  expect(hits).toEqual([]);
});
