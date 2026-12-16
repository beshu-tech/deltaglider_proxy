import { expect, test } from 'vitest';
import { adminTarget, carryQuery } from '../next/settingsNav';

test('a page of the new interface is its own target', () => {
  expect(adminTarget('access/users')).toEqual({ kind: 'page', route: { page: 'users' }, canonical: null });
  expect(adminTarget('/storage/backends/hetzner-fsn1/')).toEqual({ kind: 'page', route: { page: 'backend', name: 'hetzner-fsn1' }, canonical: null });
  expect(adminTarget('setup')).toEqual({ kind: 'page', route: { page: 'setup' }, canonical: null });
});

test('no sub-path and an old address have a page and its canonical URL', () => {
  expect(adminTarget('')).toEqual({ kind: 'page', route: { page: 'dashboard' }, canonical: '/_/admin/dashboard?ui=next' });
  expect(adminTarget('configuration/advanced/limits')).toEqual({ kind: 'page', route: { page: 'system' }, canonical: '/_/admin/system?ui=next' });
});

test('an unknown address is missing and names the nearest page', () => {
  expect(adminTarget('access/userz')).toEqual({
    kind: 'missing',
    path: 'access/userz',
    nearest: { label: 'Users', href: '/_/admin/access/users?ui=next' },
  });
});

test('every leaf of the admin IA has a page: none can be missing', async () => {
  const { ADMIN_IA } = await import('../components/adminNavigation');
  const leaves = ADMIN_IA.flatMap((g) => g.entries.flatMap((e) => [e.path, ...(e.children ?? []).map((c) => c.path)]));
  expect(leaves.filter((p) => adminTarget(p).kind !== 'page')).toEqual([]);
});

test('the query of the old address goes along; the interface flag is the new one', () => {
  expect(carryQuery('/_/admin/system?ui=next', '?ui=classic&x=1&rule=a')).toBe('/_/admin/system?ui=next&x=1&rule=a');
});
