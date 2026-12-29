/**
 * #222: an IAM row is updated only through queries/rowWrites.ts, which keeps
 * the answered version in the cache. A raw request elsewhere would make the
 * admin's own next save a 409. R51: its deletes and clones too, where a confirm
 * press takes a `Held` row (next/heldRow.ts) that only `useHeldRow` mints.
 */
import { readdirSync, readFileSync } from 'node:fs';
import { join, relative } from 'node:path';
import { expect, test } from 'vitest';

const SRC = join(import.meta.dirname, '..');
const RAW = /\b(updateUser|updateGroup|updateAuthProvider|updateMappingRule|setUsersEnabled|cloneUser|cloneGroup|deleteUser|deleteGroup|deleteAuthProvider|deleteMappingRule)\b/;

test('the raw updates of IAM rows are named only in adminApi and rowWrites', () => {
  const named = readdirSync(SRC, { recursive: true, encoding: 'utf8' })
    .filter((f) => /\.tsx?$/.test(f) && !f.startsWith('__tests__') && !f.startsWith('adminApi'))
    .filter((f) => RAW.test(readFileSync(join(SRC, f), 'utf8')))
    .map((f) => relative('.', f));
  expect(named).toEqual(['queries/rowWrites.ts']);
});

test('a held row is minted only by useHeldRow: a confirm press never sends a row that a closure kept', () => {
  const named = readdirSync(SRC, { recursive: true, encoding: 'utf8' })
    .filter((f) => /\.tsx?$/.test(f) && !f.startsWith('__tests__') && !/\.test\.tsx?$/.test(f))
    .filter((f) => /\bmintHeld\b/.test(readFileSync(join(SRC, f), 'utf8')))
    .map((f) => relative('.', f))
    .sort();
  expect(named).toEqual(['next/heldRow.ts', 'next/useHeldRow.ts']);
});
