import { describe, expect, test } from 'vitest';
import { ADMIN_IA } from '../components/adminNavigation';
import { classicAdminHref, leafCaption, newBucketHref, wantsNewBucket, withoutNewBucket, settingsGroups, titleCase, settingsHref, SETTINGS_HOME, switcherViews } from '../next/settingsNav';

describe('settingsNav', () => {
  test('the sidebar is the admin IA: every group as a category, every leaf in order, but a view of the switcher', () => {
    const groups = settingsGroups();
    expect(groups.map((g) => g.category)).toEqual(ADMIN_IA.map((g) => g.group));
    expect(groups.map((g) => g.rows.map((r) => r.label))).toEqual(ADMIN_IA.map((g) => g.entries.filter((e) => e.path !== 'dashboard').map((e) => titleCase(e.label))));
    for (const g of groups) expect(g.parent).toBeNull();
  });

  test('one place per destination: Dashboard is in the view switcher only', () => {
    const views = switcherViews('/_/browse/?ui=next', SETTINGS_HOME);
    expect(views.map((v) => v.id)).toEqual(['objects', 'dashboard', 'settings']);
    const sidebar = settingsGroups().flatMap((g) => g.rows.map((r) => r.id));
    expect(views.filter((v) => sidebar.includes(v.id))).toEqual([]);
  });

  test('Classic Interface opens the list page of the place: the classic interface has no page for one item', () => {
    expect(classicAdminHref('storage/buckets')).toBe('/_/admin/storage/buckets');
    expect(classicAdminHref('access/users/dana')).toBe('/_/admin/access/users');
    expect(classicAdminHref('system')).toBe('/_/admin/system');
  });

  test('every leaf of the sidebar opens its page of the new interface', () => {
    const rows = settingsGroups().flatMap((g) => g.rows);
    expect(rows.find((r) => r.id === 'storage/backends')?.href).toBe('/_/admin/storage/backends?ui=next');
    expect(rows.find((r) => r.id === 'access/users')?.href).toBe('/_/admin/access/users?ui=next');
    expect(rows.find((r) => r.id === 'access/groups')?.href).toBe('/_/admin/access/groups?ui=next');
    expect(rows.find((r) => r.id === 'storage/buckets')?.href).toBe('/_/admin/storage/buckets?ui=next');
    expect(rows.find((r) => r.id === 'access/credentials')?.href).toBe('/_/admin/access/credentials?ui=next');
    expect(rows.find((r) => r.id === 'access/external-auth')?.href).toBe('/_/admin/access/external-auth?ui=next');
    expect(rows.find((r) => r.id === 'access/admission')?.href).toBe('/_/admin/access/admission?ui=next');
    expect(rows.find((r) => r.id === 'storage/replication')?.href).toBe('/_/admin/storage/replication?ui=next');
    expect(rows.find((r) => r.id === 'storage/lifecycle')?.href).toBe('/_/admin/storage/lifecycle?ui=next');
    expect(rows.find((r) => r.id === 'jobs')?.href).toBe('/_/admin/jobs?ui=next');
    expect(rows.find((r) => r.id === 'system')?.href).toBe('/_/admin/system?ui=next');
    expect(rows.find((r) => r.id === 'diagnostics/delta-efficiency')?.href).toBe('/_/admin/diagnostics/delta-efficiency?ui=next');
    expect(rows.find((r) => r.id === 'access/sessions')?.href).toBe('/_/admin/access/sessions?ui=next');
    expect(rows.find((r) => r.id === 'diagnostics/audit')?.href).toBe('/_/admin/diagnostics/audit?ui=next');
    expect(rows.find((r) => r.id === 'integrations/event-outbox')?.href).toBe('/_/admin/integrations/event-outbox?ui=next');
    expect(rows.find((r) => r.id === 'diagnostics/trace')?.href).toBe('/_/admin/diagnostics/trace?ui=next');
    expect(rows.find((r) => r.id === 'diagnostics/logs')?.href).toBe('/_/admin/diagnostics/logs?ui=next');
    expect(rows.filter((r) => r.href.includes('ui=next')).map((r) => r.id).sort()).toEqual([
      'access/admission',
      'access/credentials',
      'access/external-auth',
      'access/groups',
      'access/sessions',
      'access/users',
      'diagnostics/audit',
      'diagnostics/delta-efficiency',
      'diagnostics/logs',
      'diagnostics/trace',
      'integrations/event-delivery',
      'integrations/event-outbox',
      'jobs',
      'storage/backends',
      'storage/buckets',
      'storage/lifecycle',
      'storage/replication',
      'system',
    ]);
  });

  test('every leaf of the admin IA has a page on the new interface: no sidebar row leaves it', () => {
    const rows = settingsGroups().flatMap((g) => g.rows);
    expect(rows.filter((r) => !r.href.includes('ui=next')).map((r) => r.id)).toEqual([]);
  });

  test('page URLs carry the flag; a backend name is encoded', () => {
    expect(SETTINGS_HOME).toBe('/_/admin/storage/backends?ui=next');
    expect(settingsHref({ page: 'backend', name: 'a b' })).toBe('/_/admin/storage/backends/a%20b?ui=next');
    expect(settingsHref({ page: 'user', name: 'ci+bot@x' })).toBe('/_/admin/access/users/ci%2Bbot%40x?ui=next');
    expect(settingsHref({ page: 'group', name: 'eng team' })).toBe('/_/admin/access/groups/eng%20team?ui=next');
    expect(settingsHref({ page: 'bucket', name: 'a b' })).toBe('/_/admin/storage/buckets/a%20b?ui=next');
  });

  test('a leaf description becomes a caption with no final period', () => {
    expect(leafCaption('storage/backends')).toBe('Storage backends, connection tests, encryption at rest');
    expect(leafCaption('no/such/leaf')).toBeUndefined();
  });
});

test('the New Bucket link opens the dialog on Settings › Buckets, and closing it takes the request out of the URL', () => {
  expect(newBucketHref()).toBe('/_/admin/storage/buckets?ui=next&new=bucket');
  expect(wantsNewBucket('?ui=next&new=bucket')).toBe(true);
  expect(wantsNewBucket('?ui=next')).toBe(false);
  expect(withoutNewBucket(newBucketHref())).toBe('/_/admin/storage/buckets?ui=next');
});
