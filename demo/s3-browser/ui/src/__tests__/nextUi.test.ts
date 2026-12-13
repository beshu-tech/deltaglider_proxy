import { describe, expect, test } from 'vitest';
import { classicAdminPath, isNextSearch, settingsPath, settingsRoute, withNextFlag, withoutNextFlag } from '../nextUi';

describe('nextUi', () => {
  test('the ui flag selects the new interface', () => {
    expect(isNextSearch('?ui=next')).toBe(true);
    expect(isNextSearch('q=x&ui=next')).toBe(true);
    expect(isNextSearch('?ui=classic')).toBe(false);
    expect(isNextSearch('')).toBe(false);
  });

  test('the flag is added and removed; other parameters keep their order', () => {
    expect(withNextFlag('/_/admin/storage/backends')).toBe('/_/admin/storage/backends?ui=next');
    expect(withNextFlag('/_/admin/storage/backends?ui=next')).toBe('/_/admin/storage/backends?ui=next');
    expect(withoutNextFlag('/_/browse/b/?q=x&ui=next&object=k')).toBe('/_/browse/b/?q=x&object=k');
  });

  test('Settings routes: the Backends list and one backend; nothing else is migrated', () => {
    expect(settingsRoute('storage/backends')).toEqual({ page: 'backends' });
    expect(settingsRoute('storage/backends/')).toEqual({ page: 'backends' });
    expect(settingsRoute('storage/backends/hetzner-fsn1')).toEqual({ page: 'backend', name: 'hetzner-fsn1' });
    expect(settingsRoute('storage/backends/a%20b')).toEqual({ page: 'backend', name: 'a b' });
    expect(settingsRoute('storage/backends/a/b')).toBeNull();
    expect(settingsRoute('storage/buckets')).toBeNull();
    expect(settingsRoute('')).toBeNull();
  });

  test('a route round-trips through its path; a backend has no classic page of its own', () => {
    for (const r of [{ page: 'backends' } as const, { page: 'backend', name: 'a b/c' } as const]) {
      expect(settingsRoute(settingsPath(r))).toEqual(r);
    }
    expect(classicAdminPath('storage/backends/aws-dr')).toBe('storage/backends');
    expect(classicAdminPath('access/users')).toBe('access/users');
  });
});
