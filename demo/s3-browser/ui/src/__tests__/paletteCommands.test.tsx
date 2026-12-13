import { beforeEach, expect, test } from 'vitest';
import { ADMIN_IA } from '../components/adminNavigation';
import { buildNavCommands, recentsStore, scoreMatch } from '../paletteCommands';

beforeEach(() => localStorage.clear());

test('every admin page is one command; a child reads "Parent → Child"', () => {
  const commands = buildNavCommands();
  const paths = ADMIN_IA.flatMap((g) => g.entries.flatMap((e) => [e.path, ...(e.children ?? []).map((c) => c.path)]));
  expect(commands.map((c) => c.path)).toEqual(paths);
  expect(commands.map((c) => c.id)).toEqual(paths.map((p) => `nav:${p}`));
  const users = commands.find((c) => c.path === 'access/users');
  expect(users?.keywords).toContain('Access');
  const ia = [{ group: 'G', entries: [{ label: 'Parent', path: 'p', icon: null, children: [{ label: 'Child', path: 'p/c', icon: null }] }] }] as unknown as typeof ADMIN_IA;
  expect(buildNavCommands(ia).map((c) => c.label)).toEqual(['Parent', 'Parent → Child']);
});

test('a prefix beats a substring, a substring beats a subsequence, no match is 0', () => {
  expect(scoreMatch('', 'Users')).toBe(1);
  expect(scoreMatch('us', 'Users')).toBe(1000);
  expect(scoreMatch('ser', 'Users')).toBeGreaterThan(scoreMatch('urs', 'Users'));
  expect(scoreMatch('urs', 'Users')).toBeGreaterThan(0);
  expect(scoreMatch('xyz', 'Users')).toBe(0);
  expect(scoreMatch('ser', 'Users')).toBeGreaterThan(scoreMatch('ser', 'Some Users'));
});

test('recents: most recent first, no doubles, at most max, unreadable storage is none', () => {
  const r = recentsStore('test.recents', 3);
  expect(r.load()).toEqual([]);
  r.push('a');
  r.push('b');
  r.push('a');
  expect(r.load()).toEqual(['a', 'b']);
  r.push('c');
  r.push('d');
  expect(r.load()).toEqual(['d', 'c', 'a']);
  localStorage.setItem('test.recents', '{nope');
  expect(r.load()).toEqual([]);
  localStorage.setItem('test.recents', JSON.stringify(['x', 3, 'y']));
  expect(r.load()).toEqual(['x', 'y']);
});
