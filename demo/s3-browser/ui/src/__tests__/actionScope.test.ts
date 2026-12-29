import { expect, test } from 'vitest';
import { mergeEdit } from '../next/settingWrite';

test('A turns a transition into delete, B moves the rule to another bucket: delete runs on prod with no tick', () => {
  const origin = { name: 'l1', bucket: 'logs', prefix: '', action: { type: 'transition', destination: { bucket: 'archive' } }, expire_after: '30d' };
  const base = { ...origin, bucket: 'prod' };
  const draft = { ...origin, action: 'delete' };
  const m = mergeEdit<Record<string, unknown>>(origin, base, draft);
  // Invariant asked: deleting in prod was chosen by nobody, so a tick is needed.
  expect(m.conflicts.length > 0 || (m.merged as typeof origin).bucket === 'logs').toBe(true);
});

test('A turns on mirror deletes, B moves the replication destination: deletes run on dst2 with no tick', () => {
  const origin = { name: 'r1', source: { bucket: 'src', prefix: '' }, destination: { bucket: 'dst', prefix: '' }, replicate_deletes: false };
  const base = { ...origin, destination: { bucket: 'dst2', prefix: '' } };
  const draft = { ...origin, replicate_deletes: true };
  const m = mergeEdit(origin, base, draft);
  expect(m.conflicts.length > 0 || JSON.stringify(m.merged.destination) === JSON.stringify(origin.destination)).toBe(true);
});

test('a linked conflict: the write takes their scope with your delete time, names the scope, and waits for a tick', () => {
  const origin = { name: 'l1', bucket: 'logs', prefix: '', action: 'delete' as unknown, expire_after: '30d', batch_size: 100 };
  const base = { ...origin, bucket: 'prod' };
  const draft = { ...origin, expire_after: '1d', batch_size: 50 };
  const m = mergeEdit<Record<string, unknown>>(origin, base, draft);
  expect(m.conflicts).toEqual([{ path: 'bucket', label: 'Bucket', mix: true }]);
  expect(m.merged).toMatchObject({ bucket: 'prod', expire_after: '1d', batch_size: 50 });
  expect(m.kept).toEqual(['Bucket']);
});

test('the parts of a lifecycle action merge as one unit', () => {
  const origin = { name: 'l1', bucket: 'logs', action: { type: 'transition', destination: { bucket: 'archive' }, delete_source_after_success: false } };
  const base = { ...origin, action: { ...origin.action, destination: { bucket: 'cold' } } };
  const draft = { ...origin, action: { ...origin.action, delete_source_after_success: true } };
  const m = mergeEdit<Record<string, unknown>>(origin, base, draft);
  expect(m.conflicts.length).toBeGreaterThan(0);
});

test('a change on each side of a link that is the same on both sides asks nothing', () => {
  const origin = { name: 'r1', destination: { bucket: 'dst', prefix: '' }, replicate_deletes: false };
  const both = { ...origin, destination: { bucket: 'dst2', prefix: '' }, replicate_deletes: true };
  const m = mergeEdit<Record<string, unknown>>(origin, both, both);
  expect(m.conflicts).toEqual([]);
});
