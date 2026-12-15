import { describe, expect, test } from 'vitest';
import { ADMIN_IA } from '../components/adminNavigation';
import { classicPage, CLASSIC_NOTE, leafCaption, settingsGroups, settingsHref, SETTINGS_HOME, switcherViews } from '../next/settingsNav';

describe('settingsNav', () => {
  test('the sidebar is the admin IA: every group as a category, every leaf in order, but a view of the switcher', () => {
    const groups = settingsGroups();
    expect(groups.map((g) => g.category)).toEqual(ADMIN_IA.map((g) => g.group));
    expect(groups.map((g) => g.rows.map((r) => r.label))).toEqual(ADMIN_IA.map((g) => g.entries.filter((e) => e.path !== 'dashboard').map((e) => e.label)));
    for (const g of groups) expect(g.parent).toBeNull();
  });

  test('one place per destination: Dashboard is in the view switcher only', () => {
    const views = switcherViews('/_/browse/?ui=next', SETTINGS_HOME);
    expect(views.map((v) => v.id)).toEqual(['objects', 'dashboard', 'settings']);
    const sidebar = settingsGroups().flatMap((g) => g.rows.map((r) => r.id));
    expect(views.filter((v) => sidebar.includes(v.id))).toEqual([]);
  });

  test('a row or a view that opens the classic interface says so; a migrated one does not', () => {
    const rows = settingsGroups().flatMap((g) => g.rows);
    expect(rows.find((r) => r.id === 'diagnostics/delta-efficiency')?.leaves).toBeUndefined();
    expect(rows.find((r) => r.id === 'system')?.leaves).toBeUndefined();
    expect(rows.find((r) => r.id === 'jobs')?.leaves).toBeUndefined();
    expect(rows.find((r) => r.id === 'storage/replication')?.leaves).toBeUndefined();
    expect(rows.find((r) => r.id === 'storage/lifecycle')?.leaves).toBeUndefined();
    expect(rows.find((r) => r.id === 'access/admission')?.leaves).toBeUndefined();
    expect(rows.find((r) => r.id === 'access/credentials')?.leaves).toBeUndefined();
    expect(rows.find((r) => r.id === 'access/groups')?.leaves).toBeUndefined();
    expect(rows.find((r) => r.id === 'storage/backends')?.leaves).toBeUndefined();
    for (const r of rows) expect(r.leaves === undefined).toBe(r.href.includes('ui=next'));
    const views = switcherViews('/_/browse/?ui=next', SETTINGS_HOME);
    expect(views.map((v) => v.leaves)).toEqual([undefined, undefined, undefined]);
    expect(views.find((v) => v.id === 'dashboard')?.href).toBe('/_/admin/dashboard?ui=next');
  });

  test('a classic link to a migrated page asks for the classic interface, or a user who chose the new one is sent back', () => {
    expect(classicPage('storage/buckets').href).toBe('/_/admin/storage/buckets?ui=classic');
    expect(classicPage('storage/replication', { job: 'replication:a', tab: 'verify' }).href).toBe('/_/admin/storage/replication?job=replication%3Aa&tab=verify&ui=classic');
    expect(classicPage('jobs', { kind: 'lifecycle' }).href).toBe('/_/admin/jobs?kind=lifecycle&ui=classic');
    expect(classicPage('jobs').leaves).toBe(CLASSIC_NOTE);
    expect(classicPage('system').href).toBe('/_/admin/system?ui=classic');
    expect(classicPage('diagnostics/delta-efficiency').href).toBe('/_/admin/diagnostics/delta-efficiency?ui=classic');
  });

  test('a migrated leaf opens its new page; every other leaf its classic page', () => {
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
