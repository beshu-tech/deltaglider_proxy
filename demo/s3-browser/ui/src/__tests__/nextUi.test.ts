import { describe, expect, test } from 'vitest';
import { classicAdminPath, isClassicSearch, isNextSearch, settingsItemName, settingsLeaf, settingsPath, settingsRoute, withNextFlag, withoutNextFlag } from '../nextUi';

describe('nextUi', () => {
  test('the ui flag selects the new interface', () => {
    expect(isNextSearch('?ui=next')).toBe(true);
    expect(isNextSearch('q=x&ui=next')).toBe(true);
    expect(isNextSearch('?ui=classic')).toBe(false);
    expect(isNextSearch('')).toBe(false);
  });

  test('the classic flag asks for the classic interface and replaces the new one', () => {
    expect(isClassicSearch('?ui=classic')).toBe(true);
    expect(isClassicSearch('?ui=next')).toBe(false);
    expect(isClassicSearch('')).toBe(false);
  });

  test('the flag is added and removed; other parameters keep their order', () => {
    expect(withNextFlag('/_/admin/storage/backends')).toBe('/_/admin/storage/backends?ui=next');
    expect(withNextFlag('/_/admin/storage/backends?ui=next')).toBe('/_/admin/storage/backends?ui=next');
    // A link to a heading keeps its anchor (R18-11).
    expect(withNextFlag('/_/docs/reference-configuration#s3-backend')).toBe('/_/docs/reference-configuration?ui=next#s3-backend');
    expect(withoutNextFlag('/_/docs/a?ui=next#x')).toBe('/_/docs/a#x');
    expect(withoutNextFlag('/_/browse/b/?q=x&ui=next&object=k')).toBe('/_/browse/b/?q=x&object=k');
  });

  test('Settings routes: the Users list and one user', () => {
    expect(settingsRoute('access/users')).toEqual({ page: 'users' });
    expect(settingsRoute('/access/users/')).toEqual({ page: 'users' });
    expect(settingsRoute('access/users/ci-uploader')).toEqual({ page: 'user', name: 'ci-uploader' });
    expect(settingsRoute('access/users/ci%2Bbot%40x')).toEqual({ page: 'user', name: 'ci+bot@x' });
    expect(settingsRoute('access/users/a/b')).toBeNull();
    expect(settingsRoute('access/credentials')).toEqual({ page: 'credentials' });
    expect(settingsRoute('access/external-auth')).toEqual({ page: 'externalAuth' });
    expect(settingsRoute('access/admission')).toEqual({ page: 'admission' });
    expect(settingsRoute('storage/replication')).toEqual({ page: 'replication' });
    expect(settingsRoute('storage/lifecycle')).toEqual({ page: 'lifecycle' });
    expect(settingsRoute('jobs')).toEqual({ page: 'jobs' });
    expect(settingsRoute('system')).toEqual({ page: 'system' });
    expect(settingsRoute('diagnostics/delta-efficiency')).toEqual({ page: 'compression' });
    expect(settingsLeaf({ page: 'user', name: 'dana' })).toBe('access/users');
    expect(settingsItemName({ page: 'user', name: 'dana' })).toBe('dana');
    expect(settingsItemName({ page: 'users' })).toBeNull();
    expect(classicAdminPath('access/users/dana')).toBe('access/users');
  });

  test('Settings routes: the Groups list and one group', () => {
    expect(settingsRoute('access/groups')).toEqual({ page: 'groups' });
    expect(settingsRoute('access/groups/eng%20team')).toEqual({ page: 'group', name: 'eng team' });
    expect(settingsRoute('access/groups/a/b')).toBeNull();
    expect(settingsRoute('access/sessions')).toEqual({ page: 'sessions' });
    expect(settingsRoute('diagnostics/audit')).toEqual({ page: 'audit' });
    expect(settingsRoute('integrations/event-outbox')).toEqual({ page: 'events' });
    expect(settingsRoute('integrations/event-delivery')).toEqual({ page: 'delivery' });
    expect(settingsRoute('diagnostics/trace')).toEqual({ page: 'trace' });
    expect(settingsRoute('diagnostics/logs')).toEqual({ page: 'logs' });
    expect(settingsRoute('diagnostics/logs/x')).toBeNull();
    expect(settingsRoute('dashboard')).toEqual({ page: 'dashboard' });
    expect(settingsRoute('dashboard/x')).toBeNull();
    expect(settingsRoute('access/sessions/abc')).toBeNull();
    expect(settingsLeaf({ page: 'group', name: 'ops' })).toBe('access/groups');
    expect(settingsItemName({ page: 'group', name: 'ops' })).toBe('ops');
    expect(classicAdminPath('access/groups/ops')).toBe('access/groups');
  });

  test('Settings routes: the Backends list and one backend; nothing else is migrated', () => {
    expect(settingsRoute('storage/backends')).toEqual({ page: 'backends' });
    expect(settingsRoute('storage/backends/')).toEqual({ page: 'backends' });
    expect(settingsRoute('storage/backends/hetzner-fsn1')).toEqual({ page: 'backend', name: 'hetzner-fsn1' });
    expect(settingsRoute('storage/backends/a%20b')).toEqual({ page: 'backend', name: 'a b' });
    expect(settingsRoute('storage/backends/a/b')).toBeNull();
    expect(settingsRoute('storage/replication/x')).toBeNull();
    expect(settingsRoute('')).toBeNull();
  });

  test('Settings routes: the Buckets list and one bucket', () => {
    expect(settingsRoute('storage/buckets')).toEqual({ page: 'buckets' });
    expect(settingsRoute('storage/buckets/releases')).toEqual({ page: 'bucket', name: 'releases' });
    expect(settingsRoute('storage/buckets/a/b')).toBeNull();
    expect(settingsLeaf({ page: 'bucket', name: 'releases' })).toBe('storage/buckets');
    expect(classicAdminPath('storage/buckets/releases')).toBe('storage/buckets');
  });

  test('a route round-trips through its path; a backend has no classic page of its own', () => {
    for (const r of [{ page: 'backends' } as const, { page: 'backend', name: 'a b/c' } as const, { page: 'buckets' } as const, { page: 'bucket', name: 'db-archive' } as const, { page: 'users' } as const, { page: 'user', name: 'ci+bot@x' } as const, { page: 'groups' } as const, { page: 'group', name: 'a+b c' } as const, { page: 'sessions' } as const, { page: 'audit' } as const, { page: 'events' } as const, { page: 'dashboard' } as const]) {
      expect(settingsRoute(settingsPath(r))).toEqual(r);
    }
    expect(classicAdminPath('storage/backends/aws-dr')).toBe('storage/backends');
    expect(classicAdminPath('access/users')).toBe('access/users');
  });
});
