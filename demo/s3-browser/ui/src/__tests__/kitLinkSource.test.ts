// R10-4: a react-aria Link has no style of its own (browser blue): every Link of the new interface names a class.
import { readdirSync, readFileSync } from 'node:fs';
import { join } from 'node:path';
import { expect, test } from 'vitest';

const SRC = join(__dirname, '..');
const LINK_TAG = /<Link\b(?:[^>]|=>)*>/g;
const withoutClass = (text: string) => (text.match(LINK_TAG) ?? []).filter((tag) => !/\bclassName=/.test(tag));

const files = readdirSync(SRC, { recursive: true, encoding: 'utf8' })
  .filter((f) => /^(next|kit)[/\\].*\.tsx$/.test(f))
  .map((f) => ({ file: f, text: readFileSync(join(SRC, f), 'utf8') }));

test('every Link of next and kit carries a class (kit-link for running text)', () => {
  expect(files.flatMap((f) => withoutClass(f.text).map((t) => `${f.file}: ${t.slice(0, 80)}`))).toEqual([]);
});

test('the guard sees a bare Link, also with an arrow function in a prop', () => {
  expect(withoutClass('<Link href="/x">a</Link>')).toHaveLength(1);
  expect(withoutClass('<Link onPress={() => go()} href="/x">a</Link>')).toHaveLength(1);
  expect(withoutClass('<Link className="kit-link" href="/x">a</Link>')).toHaveLength(0);
});
