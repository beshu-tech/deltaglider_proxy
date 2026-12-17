/**
 * A name (backend, bucket, user) shows as typed: `HetznerHelsinki1` is never "hetznerhelsinki1".
 * No style may change the case of text to lower or capitalized; upper-case eyebrows are allowed.
 */
import { readdirSync, readFileSync, statSync } from 'node:fs';
import { join } from 'node:path';
import { expect, test } from 'vitest';

const SRC = join(__dirname, '..');
const CASE_CHANGE = /(text-transform:\s*(lowercase|capitalize)|textTransform:\s*['"](lowercase|capitalize)['"])/;

function files(dir: string): string[] {
  return readdirSync(dir).flatMap((name) => {
    const path = join(dir, name);
    if (statSync(path).isDirectory()) return name === '__tests__' ? [] : files(path);
    return /\.(tsx|ts|css)$/.test(name) ? [path] : [];
  });
}

test('no style lowercases or capitalizes text (R2-36)', () => {
  const hits = files(SRC).filter((f) => CASE_CHANGE.test(readFileSync(f, 'utf8')));
  expect(hits.map((f) => f.slice(SRC.length + 1))).toEqual([]);
});
