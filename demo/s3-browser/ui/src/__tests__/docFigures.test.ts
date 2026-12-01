/** The ```delta-fit fence: its parser and the figure it becomes. */
import { expect, test } from 'vitest';
import { parseDeltaFit, rehypeDocFigures } from '../docFigures';
import type { HastNode } from '../docTables';

const BODY = [
  'good-title: Deltas well',
  'good-lane: Four versions of a `.tar` | one full copy',
  'good: Archives | .tar .zip',
  'poor-title: Stored whole',
  'poor-lane: Four versions of a `.tar.xz` | four full copies',
  'poor: Media | .mp4',
  'fix: Use `gzip --rsyncable`.',
].join('\n');

const fence = (body: string): HastNode => ({
  type: 'root',
  children: [{ type: 'element', tagName: 'pre', children: [{ type: 'element', tagName: 'code', properties: { className: ['language-delta-fit'] }, children: [{ type: 'text', value: body }] }] }],
});

const all = (n: HastNode): HastNode[] => [n, ...(n.children ?? []).flatMap(all)];
const byClass = (n: HastNode, cls: string) => all(n).filter((c) => (c.properties?.className as string[] | undefined)?.includes(cls));
const textOf = (n: HastNode): string => (n.type === 'text' ? n.value ?? '' : (n.children ?? []).map(textOf).join(''));

test('parses groups, lanes and the fix line', () => {
  const fig = parseDeltaFit(BODY);
  expect(fig.groups.good).toEqual([{ name: 'Archives', exts: ['.tar', '.zip'] }]);
  expect(fig.lane.poor).toEqual({ label: 'Four versions of a `.tar.xz`', note: 'four full copies' });
  expect(fig.fix).toBe('Use `gzip --rsyncable`.');
});

test.each([
  ['an unknown key', BODY + '\nmaybe: x'],
  ['a group without extensions', BODY + '\ngood: Lonely'],
  ['a side without groups', BODY.replace('poor: Media | .mp4\n', '')],
  ['no fix line', BODY.replace(/\nfix:.*/, '')],
])('refuses %s', (_, body) => {
  expect(() => parseDeltaFit(body)).toThrow(/delta-fit/);
});

test('the fence becomes the figure: one full copy plus slivers against four full copies', () => {
  const tree = fence(BODY);
  rehypeDocFigures()(tree);
  const [figure] = tree.children!;
  expect(figure.tagName).toBe('figure');
  const [good, poor] = byClass(figure, 'dff-lane');
  expect(good.properties?.dataSide).toBe('good');
  expect(byClass(good, 'dff-seg-full')).toHaveLength(1);
  expect(byClass(good, 'dff-seg-sliver')).toHaveLength(3);
  expect(byClass(good, 'dff-seg-saved')).toHaveLength(1);
  expect(byClass(poor, 'dff-seg-full').map(textOf)).toEqual(['v1', 'v2', 'v3', 'v4']);
  expect(byClass(figure, 'dff-chip').map(textOf)).toEqual(['.tar', '.zip', '.mp4']);
  // Backticks in the text become code.
  expect(all(byClass(figure, 'dff-fix')[0]).filter((c) => c.tagName === 'code').map(textOf)).toEqual(['gzip --rsyncable']);
});

test('other code blocks stay as they are', () => {
  const tree = fence('x');
  (tree.children![0].children![0].properties as { className: string[] }).className = ['language-yaml'];
  rehypeDocFigures()(tree);
  expect(tree.children![0].tagName).toBe('pre');
});
