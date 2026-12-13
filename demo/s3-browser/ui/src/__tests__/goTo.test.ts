import { describe, expect, test } from 'vitest';
import { goToCount, goToItems, goToSections, type GoToSources } from '../next/goTo';
import { isGoToKey } from '../next/shortcuts';
import { CLASSIC_NOTE } from '../next/settingsNav';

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
    expect(items.find((i) => i.id === 'settings:access/groups')?.leaves).toBe(CLASSIC_NOTE);
    expect(items.find((i) => i.id === 'settings:dashboard')).toMatchObject({ leaves: CLASSIC_NOTE, detail: 'Observability' });
  });

  test('a user who cannot administer gets no settings pages, users or backends', () => {
    const items = goToItems(src({ canAdmin: false, users: [{ name: 'ann' }], backends: [{ name: 'b1' }] }));
    expect(items.map((i) => i.id)).toEqual(['bucket:photos', 'bucket:releases']);
  });

  test('users and backends open their page of the new interface', () => {
    const items = goToItems(src({ users: [{ name: 'ann' }], backends: [{ name: 'hot store' }] }));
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
      expect(s[s.length - 1]).toMatchObject({ title: 'Users and Backends', items: [expect.objectContaining({ label: 'Sign In to Settings' })] });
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
