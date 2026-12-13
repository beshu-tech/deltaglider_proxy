import { describe, expect, test } from 'vitest';
import { ADMIN_IA } from '../components/adminNavigation';
import { leafCaption, settingsGroups, settingsHref, SETTINGS_HOME } from '../next/settingsNav';

describe('settingsNav', () => {
  test('the sidebar is the admin IA: every group as a category, every leaf in order', () => {
    const groups = settingsGroups();
    expect(groups.map((g) => g.category)).toEqual(ADMIN_IA.map((g) => g.group));
    expect(groups.map((g) => g.rows.map((r) => r.label))).toEqual(ADMIN_IA.map((g) => g.entries.map((e) => e.label)));
    for (const g of groups) expect(g.parent).toBeNull();
  });

  test('a migrated leaf opens its new page; every other leaf its classic page', () => {
    const rows = settingsGroups().flatMap((g) => g.rows);
    expect(rows.find((r) => r.id === 'storage/backends')?.href).toBe('/_/admin/storage/backends?ui=next');
    expect(rows.find((r) => r.id === 'access/users')?.href).toBe('/_/admin/access/users?ui=next');
    expect(rows.find((r) => r.id === 'access/groups')?.href).toBe('/_/admin/access/groups');
    expect(rows.filter((r) => r.href.includes('ui=next')).map((r) => r.id).sort()).toEqual(['access/users', 'storage/backends']);
  });

  test('page URLs carry the flag; a backend name is encoded', () => {
    expect(SETTINGS_HOME).toBe('/_/admin/storage/backends?ui=next');
    expect(settingsHref({ page: 'backend', name: 'a b' })).toBe('/_/admin/storage/backends/a%20b?ui=next');
    expect(settingsHref({ page: 'user', name: 'ci+bot@x' })).toBe('/_/admin/access/users/ci%2Bbot%40x?ui=next');
  });

  test('a leaf description becomes a caption with no final period', () => {
    expect(leafCaption('storage/backends')).toBe('Storage backends, connection tests, encryption at rest');
    expect(leafCaption('no/such/leaf')).toBeUndefined();
  });
});
