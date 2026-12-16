import { describe, expect, test } from 'vitest';
import { goToCount, goToItems, goToSections, parsePathQuery, pathFolders, pathItem, searchItem, type GoToSources } from '../next/goTo';
import { isGoToKey } from '../next/shortcuts';

const objectsHref = (bucket: string, prefix: string) => `/_/browse/${bucket}/${prefix}?ui=next`;
const src = (over: Partial<GoToSources> = {}): GoToSources => ({
  buckets: [{ name: 'photos' }, { name: 'releases' }],
  canAdmin: true,
  objectsHref,
  ...over,
});
const titles = (s: ReturnType<typeof goToSections>) => s.map((x) => x.title);
const labels = (s: ReturnType<typeof goToSections>, title: string) => s.find((x) => x.title === title)?.items.map((i) => i.label);

describe('Go To items', () => {
  test('buckets open their root; settings pages open the new page or the marked classic page', () => {
    const items = goToItems(src());
    expect(items.find((i) => i.id === 'bucket:photos')).toMatchObject({ label: 'photos', href: '/_/browse/photos/?ui=next' });
    const backends = items.find((i) => i.id === 'settings:storage/backends');
    expect(backends?.href).toContain('ui=next');
    expect(backends?.leaves).toBeUndefined();
    expect(items.find((i) => i.id === 'settings:access/groups')?.leaves).toBeUndefined();
    expect(items.find((i) => i.id === 'settings:access/admission')?.leaves).toBeUndefined();
    expect(items.find((i) => i.id === 'settings:storage/replication')?.leaves).toBeUndefined();
    expect(items.find((i) => i.id === 'settings:system')?.leaves).toBeUndefined();
    expect(items.find((i) => i.id === 'settings:diagnostics/delta-efficiency')?.leaves).toBeUndefined();
    expect(items.find((i) => i.id === 'settings:jobs')?.leaves).toBeUndefined();
    const dashboard = items.find((i) => i.id === 'settings:dashboard');
    expect(dashboard).toMatchObject({ href: '/_/admin/dashboard?ui=next', detail: 'Observability' });
    expect(dashboard?.leaves).toBeUndefined();
  });

  test('the setup wizard opens its page of the new interface, for admins only', () => {
    const wizard = goToItems(src()).find((i) => i.id === 'settings:setup');
    expect(wizard).toMatchObject({ label: 'Setup Wizard', href: '/_/admin/setup?ui=next' });
    expect(wizard?.leaves).toBeUndefined();
    expect(goToItems(src({ canAdmin: false })).some((i) => i.id === 'settings:setup')).toBe(false);
  });

  test('a user who cannot administer gets no settings pages, users or backends', () => {
    const items = goToItems(src({ canAdmin: false, users: [{ name: 'ann' }], backends: [{ name: 'b1' }] }));
    expect(items.map((i) => i.id)).toEqual(['bucket:photos', 'bucket:releases']);
  });

  test('users, groups and backends open their page of the new interface', () => {
    const items = goToItems(src({ users: [{ name: 'ann' }], groups: [{ name: 'eng team' }], backends: [{ name: 'hot store' }] }));
    expect(items.find((i) => i.id === 'group:eng team')?.href).toBe('/_/admin/access/groups/eng%20team?ui=next');
    expect(items.find((i) => i.id === 'user:ann')?.href).toBe('/_/admin/access/users/ann?ui=next');
    expect(items.find((i) => i.id === 'backend:hot store')?.href).toBe('/_/admin/storage/backends/hot%20store?ui=next');
  });
});

describe('Go To sections', () => {
  test('a refused admin listing shows Sign In to Settings under any query, never an empty list', () => {
    const items = goToItems(src({ adminSignIn: true }));
    expect(items.find((i) => i.id === 'signin:settings')).toMatchObject({ label: 'Sign In to Settings', href: '/_/admin/storage/backends?ui=next' });
    for (const q of ['', 'ann', 'zzzz']) {
      const s = goToSections(q, items, []);
      expect(s[s.length - 1]).toMatchObject({ title: 'Users, Groups and Backends', items: [expect.objectContaining({ label: 'Sign In to Settings' })] });
    }
    expect(goToItems(src({ canAdmin: false, adminSignIn: true })).some((i) => i.id === 'signin:settings')).toBe(false);
  });

  test('no query: Recent first (only ids that still resolve), then Buckets and Settings; never users or backends', () => {
    const items = goToItems(src({ users: [{ name: 'ann' }] }));
    const s = goToSections('', items, ['settings:access/users', 'bucket:gone', 'bucket:photos']);
    expect(titles(s)).toEqual(['Recent', 'Buckets', 'Settings']);
    expect(labels(s, 'Recent')).toEqual(['Users', 'photos']);
    expect(s[0].items.map((i) => i.key)).toEqual(['recent:settings:access/users', 'recent:bucket:photos']);
  });

  test('a query: matches only, best first, each section capped; Recent is gone', () => {
    const many = Array.from({ length: 20 }, (_, i) => ({ name: `logs-${i}` }));
    const items = goToItems(src({ buckets: many, users: [{ name: 'ann' }, { name: 'bob' }] }));
    const s = goToSections('log', items, ['bucket:logs-1']);
    expect(titles(s)).toEqual(['Buckets', 'Settings']);
    expect(s[0].items).toHaveLength(8);
    expect(labels(s, 'Settings')).toEqual(['Audit log', 'Event log', 'System logs']);
    expect(titles(goToSections('ann', items, []))[0]).toBe('Users');
    const withGroups = goToItems(src({ groups: [{ name: 'release-team' }] }));
    expect(labels(goToSections('release-t', withGroups, []), 'Groups')).toEqual(['release-team']);
    expect(titles(goToSections('', withGroups, []))).not.toContain('Groups');
    expect(goToSections('zzzz', items, [])).toEqual([]);
  });

  test('the result count is the number of rows, for the live region', () => {
    expect(goToCount([])).toBe('No results');
    const s = goToSections('photos', goToItems(src()), []);
    expect(goToCount(s)).toBe('1 result');
    expect(goToCount(goToSections('', goToItems(src({ canAdmin: false })), []))).toBe('2 results');
  });
});

describe('isGoToKey', () => {
  const k = (over: Partial<KeyboardEvent>) => ({ key: 'k', metaKey: false, ctrlKey: false, shiftKey: false, altKey: false, ...over });
  test('Ctrl+K on Linux and Windows, in a text field too (Firefox moves to its search bar otherwise)', () => {
    expect(isGoToKey(k({ ctrlKey: true }), false, false)).toBe(true);
    expect(isGoToKey(k({ ctrlKey: true }), false, true)).toBe(true);
    expect(isGoToKey(k({ key: 'K', ctrlKey: true }), false, false)).toBe(true);
    expect(isGoToKey(k({ metaKey: true }), false, false)).toBe(false);
  });
  test('⌘K on Apple; Ctrl+K too, but not in a text field, where it deletes to the end of the line', () => {
    expect(isGoToKey(k({ metaKey: true }), true, true)).toBe(true);
    expect(isGoToKey(k({ ctrlKey: true }), true, false)).toBe(true);
    expect(isGoToKey(k({ ctrlKey: true }), true, true)).toBe(false);
  });
  test('Shift, Alt, both modifiers or no modifier: not Go To', () => {
    for (const apple of [true, false]) {
      expect(isGoToKey(k({ ctrlKey: true, shiftKey: true }), apple, false)).toBe(false);
      expect(isGoToKey(k({ ctrlKey: true, altKey: true }), apple, false)).toBe(false);
      expect(isGoToKey(k({ ctrlKey: true, metaKey: true }), apple, false)).toBe(false);
      expect(isGoToKey(k({}), apple, false)).toBe(false);
      expect(isGoToKey(k({ key: 'j', ctrlKey: true, metaKey: apple }), apple, false)).toBe(false);
    }
  });
});

describe('path go-to', () => {
  const names = ['photos', 'releases'];
  test('a known bucket, a folder and the start of a child name', () => {
    expect(parsePathQuery('photos/2024/ma', names)).toEqual({ bucket: 'photos', prefix: '2024/', partial: 'ma' });
    expect(parsePathQuery('/photos/', names)).toEqual({ bucket: 'photos', prefix: '', partial: '' });
    expect(parsePathQuery('releases/v1', names)).toEqual({ bucket: 'releases', prefix: '', partial: 'v1' });
  });
  test('no slash or an unknown bucket is not a path', () => {
    expect(parsePathQuery('photos', names)).toBeNull();
    expect(parsePathQuery('nope/x', names)).toBeNull();
    expect(parsePathQuery('', names)).toBeNull();
  });
  test('the folder itself, then the children that start with the partial name (any case)', () => {
    const kids = ['2024/jan/', '2024/Mar/', '2024/may/'];
    expect(pathFolders({ bucket: 'photos', prefix: '2024/', partial: '' }, kids, objectsHref).map((i) => i.label)).toEqual(['photos/2024/', 'photos/2024/jan/', 'photos/2024/Mar/', 'photos/2024/may/']);
    const ma = pathFolders({ bucket: 'photos', prefix: '2024/', partial: 'ma' }, kids, objectsHref);
    expect(ma.map((i) => i.label)).toEqual(['photos/2024/Mar/', 'photos/2024/may/']);
    expect(ma[0]).toMatchObject({ id: 'path:photos/2024/Mar/', href: '/_/browse/photos/2024/Mar/?ui=next', icon: 'folder' });
  });
  test('the folders come first; a recent folder resolves from its id alone', () => {
    const items = [...goToItems(src()), pathItem('path:photos/2024/', objectsHref)!];
    const s = goToSections('photos/', items, [], [pathItem('path:photos/', objectsHref)!]);
    expect(s[0]).toMatchObject({ title: 'Folders', items: [expect.objectContaining({ label: 'photos/' })] });
    const r = goToSections('', items, ['path:photos/2024/']);
    expect(r[0]).toMatchObject({ title: 'Recent', items: [expect.objectContaining({ label: 'photos/2024/', key: 'recent:path:photos/2024/' })] });
    expect(pathItem('bucket:photos', objectsHref)).toBeNull();
  });
});

describe('Search Bucket… in Go To', () => {
  const searchHref = (b: string, p: string, q: string) => `/_/browse/${b}/${p}?ui=next&view=search${q ? `&find=${q}` : ''}`;
  test('only on a bucket; with a text, the search for it', () => {
    expect(searchItem(null, 'x', searchHref)).toBeNull();
    expect(searchItem({ bucket: 'releases', prefix: 'v1/' }, '', searchHref)).toMatchObject({ label: 'Search Bucket…', detail: 'releases/v1/', href: '/_/browse/releases/v1/?ui=next&view=search' });
    expect(searchItem({ bucket: 'releases', prefix: '' }, ' arm ', searchHref)).toMatchObject({ label: 'Search Bucket for “arm”', href: '/_/browse/releases/?ui=next&view=search&find=arm' });
  });

  test('the search comes after the places, so Enter opens a place that matches and the search otherwise', () => {
    const search = searchItem({ bucket: 'releases', prefix: '' }, 'pho', searchHref);
    expect(titles(goToSections('pho', goToItems(src()), [], [], search))).toEqual(['Buckets', 'Search']);
    const none = searchItem({ bucket: 'releases', prefix: '' }, 'zzz', searchHref);
    const sections = goToSections('zzz', goToItems(src()), [], [], none);
    expect(titles(sections)).toEqual(['Search']);
    expect(goToCount(sections)).toBe('No results');
    expect(goToCount(goToSections('pho', goToItems(src()), [], [], search))).toBe('1 result');
  });
});
