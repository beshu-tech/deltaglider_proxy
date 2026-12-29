import { expect, test } from 'vitest';
import { mergeEdit } from '../next/settingWrite';

test('a lifecycle rule scope (bucket + prefix) does not merge into a scope neither admin chose without a tick', () => {
  const origin = { name: 'l1', bucket: 'logs', prefix: '', action: 'delete', expire_after: '30d' };
  const base = { ...origin, bucket: 'prod' }; // admin B moves the rule to bucket prod
  const draft = { ...origin, prefix: 'tmp/' }; // admin A narrows it to tmp/ in logs
  const m = mergeEdit(origin, base, draft);
  // Invariant: deleting prod/tmp/ was chosen by nobody, so it must ask a tick.
  expect(m.conflicts.length > 0 || (m.merged.bucket === 'logs' || m.merged.prefix === '')).toBe(true);
});

test('a replication destination (bucket + prefix) does not merge per field', () => {
  const origin = { name: 'r1', destination: { bucket: 'dst', prefix: '' } };
  const base = { ...origin, destination: { bucket: 'dst2', prefix: '' } };
  const draft = { ...origin, destination: { bucket: 'dst', prefix: 'backup/' } };
  const m = mergeEdit(origin, base, draft);
  expect(m.conflicts.length > 0 || JSON.stringify(m.merged.destination) !== JSON.stringify({ bucket: 'dst2', prefix: 'backup/' })).toBe(true);
});

test('a scope that only the other admin changed is kept whole, next to your change of another field', () => {
  const origin = { name: 'l1', bucket: 'logs', prefix: '', expire_after: '30d', batch_size: 100 };
  const base = { ...origin, bucket: 'prod', prefix: 'tmp/' };
  const draft = { ...origin, batch_size: 50 };
  const m = mergeEdit(origin, base, draft);
  expect(m.conflicts).toEqual([]);
  expect(m.merged).toMatchObject({ bucket: 'prod', prefix: 'tmp/', batch_size: 50 });
});

test('the objects of an event destination (select) merge as one unit: their bucket with your prefix asks a tick', () => {
  const origin = { name: 'hook', select: { bucket: 'a', prefix: '' } };
  const base = { ...origin, select: { bucket: 'b', prefix: '' } };
  const draft = { ...origin, select: { bucket: 'a', prefix: 'x/' } };
  const m = mergeEdit(origin, base, draft);
  expect(m.conflicts).toEqual([{ path: 'select\u0000bucket', label: 'Select bucket', mix: true }]);
  expect(m.merged.select).toEqual({ bucket: 'b', prefix: 'x/' });
});
