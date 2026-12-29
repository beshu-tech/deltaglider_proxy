/**
 * #222: an IAM row is updated only through queries/rowWrites.ts, which keeps
 * the answered version in the cache. A raw request elsewhere would make the
 * admin's own next save a 409.
 */
import { readdirSync, readFileSync } from 'node:fs';
import { join, relative } from 'node:path';
import { expect, test } from 'vitest';

const SRC = join(import.meta.dirname, '..');
const RAW = /\b(updateUser|updateGroup|updateAuthProvider|updateMappingRule|setUsersEnabled|cloneUser|cloneGroup)\b/;

test('the raw updates of IAM rows are named only in adminApi and rowWrites', () => {
  const named = readdirSync(SRC, { recursive: true, encoding: 'utf8' })
    .filter((f) => /\.tsx?$/.test(f) && !f.startsWith('__tests__') && !f.startsWith('adminApi'))
    .filter((f) => RAW.test(readFileSync(join(SRC, f), 'utf8')))
    .map((f) => relative('.', f));
  expect(named).toEqual(['queries/rowWrites.ts']);
});
