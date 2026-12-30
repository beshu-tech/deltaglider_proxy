/**
 * #222: an IAM row is updated only through queries/rowWrites.ts, which keeps
 * the answered version in the cache. A raw request elsewhere would make the
 * admin's own next save a 409. R51: its deletes and clones too, where a confirm
 * press takes a `Held` row (next/heldRow.ts) that only `useHeldRow` mints.
 */
import { readdirSync, readFileSync } from 'node:fs';
import { join, relative } from 'node:path';
import { QueryClient } from '@tanstack/react-query';
import { expect, test } from 'vitest';
import { deleteAuthProvider, deleteGroup, deleteUser, type IamGroup, type IamUser, type RowRef } from '../adminApi';
import type { Held, Laned } from '../next/heldRow';
import { NOTHING_GOES } from '../next/deleteCascade';
import { deleteRowRef, describeGroup, NOT_SHOWN, removeRow, saveGroup, saveUser, switchRow, switchUsers } from '../queries/rowWrites';

const SRC = join(import.meta.dirname, '..');
const RAW = /\b(updateUser|updateGroup|updateAuthProvider|updateMappingRule|setUsersEnabled|cloneUser|cloneGroup|deleteUser|deleteGroup|deleteAuthProvider|deleteMappingRule)\b/;

test('the raw updates of IAM rows are named only in adminApi and rowWrites', () => {
  const named = readdirSync(SRC, { recursive: true, encoding: 'utf8' })
    .filter((f) => /\.tsx?$/.test(f) && !f.startsWith('__tests__') && !f.startsWith('adminApi'))
    .filter((f) => RAW.test(readFileSync(join(SRC, f), 'utf8')))
    .map((f) => relative('.', f));
  expect(named).toEqual(['queries/rowWrites.ts']);
});

test('a held row is minted only by useHeldRow and holdRow: a write never sends a row that a closure kept, and every one carries its lane mark', () => {
  const named = readdirSync(SRC, { recursive: true, encoding: 'utf8' })
    .filter((f) => /\.tsx?$/.test(f) && !f.startsWith('__tests__') && !/\.test\.tsx?$/.test(f))
    .filter((f) => /\bmintHeld\b/.test(readFileSync(join(SRC, f), 'utf8')))
    .map((f) => relative('.', f))
    .sort();
  expect(named).toEqual(['next/heldRow.ts', 'next/useHeldRow.ts', 'queries/rowWrites.ts']);
});

test('the rows a delete sends are named only from the lists a page read: by rowWrites and the dialog hook', () => {
  const named = readdirSync(SRC, { recursive: true, encoding: 'utf8' })
    .filter((f) => /\.tsx?$/.test(f) && !f.startsWith('__tests__') && !/\.test\.tsx?$/.test(f))
    .filter((f) => /\bnameCascade\b/.test(readFileSync(join(SRC, f), 'utf8')))
    .map((f) => relative('.', f))
    .sort();
  expect(named).toEqual(['queries/cascade.ts', 'queries/rowWrites.ts']);
});

test('a write takes a held row: a plain row does not type-check', () => {
  const qc = new QueryClient();
  const row = { id: 1, version: 'v1' };
  const [dana, eng] = [{} as IamUser, {} as IamGroup];
  const unlaned = {} as Held<RowRef, string, null>;
  const laned = {} as Laned<IamUser>;
  // Never called: `tsc` is the test, and each line below fails it when the `@ts-expect-error` has no error to expect.
  const never = () => {
    // @ts-expect-error a plain row has no lane mark
    void saveUser(qc, row, {});
    // @ts-expect-error a plain row has no lane mark
    void saveGroup(qc, row, {});
    // @ts-expect-error a plain row has no lane mark
    void switchRow(qc, 'user', dana, { enabled: true });
    // @ts-expect-error a plain row has no lane mark
    void describeGroup(qc, eng, 'text');
    // @ts-expect-error a plain row has no lane mark
    void switchUsers(qc, [row], true);
    // @ts-expect-error a plain row has no lane mark
    void removeRow(qc, 'user', row, NOT_SHOWN);
    // @ts-expect-error a delete from a dialog says what the dialog showed
    void removeRow(qc, 'user', laned);
    // @ts-expect-error a hand-built list of rows is not what a dialog showed (`nameCascade` makes it)
    void removeRow(qc, 'group', laned as unknown as Laned<IamGroup>, { shown: 'rows', named: { cascade: NOTHING_GOES, marks: [] } });
    // @ts-expect-error a held row with no lane (useHeldRow given none) has no lane mark
    void saveUser(qc, unlaned, {});
    // @ts-expect-error a delete names the rows that go with it
    void deleteGroup(row);
    // @ts-expect-error a delete names the rows that go with it
    void deleteUser(row);
    // @ts-expect-error a delete names the rows that go with it
    void deleteAuthProvider(row);
    // @ts-expect-error a group delete names its mapping rules, not ids
    void deleteGroup(row, { groups: [], identities: [] });
    // @ts-expect-error a classic delete says what its confirm showed
    void deleteRowRef(qc, 'group', row);
    // @ts-expect-error a failed confirm read is not "no rows": it has its own tag
    void deleteRowRef(qc, 'group', { ...row, confirmed: null });
  };
  expect(never).toBeTypeOf('function');
});
