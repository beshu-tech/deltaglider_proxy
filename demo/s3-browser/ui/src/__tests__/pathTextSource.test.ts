// R10-8: a path in a column of the new interface goes through PathText (it wraps on a phone); TruncatedName stays for names.
import { readdirSync, readFileSync } from 'node:fs';
import { join } from 'node:path';
import { expect, test } from 'vitest';

const SRC = join(__dirname, '..');
/** Pages whose TruncatedName shows a name (bucket, user, group, session, an object's last segment), never a path. */
const NAME_PAGES = ['next/BucketsPage.tsx', 'next/GroupsPage.tsx', 'next/ObjectsPage.tsx', 'next/SessionsPage.tsx', 'next/UsersPage.tsx'];
const uses = (text: string) => /<TruncatedName\b/.test(text);

test('a page of the new interface cuts a path only through PathText', () => {
  const offenders = readdirSync(join(SRC, 'next'), { encoding: 'utf8' })
    .filter((f) => f.endsWith('.tsx'))
    .map((f) => `next/${f}`)
    .filter((f) => !NAME_PAGES.includes(f) && uses(readFileSync(join(SRC, f), 'utf8')));
  expect(offenders).toEqual([]);
});

test('the guard sees a TruncatedName', () => {
  expect(uses('<TruncatedName text={r.key} />')).toBe(true);
  expect(uses('<PathText text={r.key} />')).toBe(false);
});
