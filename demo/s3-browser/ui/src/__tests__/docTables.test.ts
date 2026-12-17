/** The shared docs-table transform: badges, chips, data hooks and the cards class. */
import { describe, expect, test } from 'vitest';
import { SEARCHABLE_TABLE_MIN_ROWS, decorateTable, fitBadge, rowRank, type HastNode } from '../docTables';

const text = (value: string): HastNode => ({ type: 'text', value });
const el = (tagName: string, children: HastNode[], properties: Record<string, unknown> = {}): HastNode => ({
  type: 'element',
  tagName,
  properties,
  children,
});

function table(headers: string[], rows: string[][]): HastNode {
  return el('table', [
    el('thead', [el('tr', headers.map((h) => el('th', [text(h)])))]),
    el('tbody', rows.map((r) => el('tr', r.map((c) => el('td', [text(c)]))))),
  ]);
}

const cells = (t: HastNode) => t.children![1].children!.map((tr) => tr.children!);

describe('fitBadge', () => {
  test.each([
    ['Good', 'good', null],
    ['Good — add it', 'good', 'add it'],
    ['Depends — add it', 'depends', 'add it'],
    ['Poor', 'poor', null],
  ])('%s', (value, tone, note) => {
    expect(fitBadge(value)).toMatchObject({ tone, note });
  });
});

test('a short table gets badges only', () => {
  const t = table(['Delta fit', 'Kind'], [['Good — add it', 'Archive, Package']]);
  expect(decorateTable(t)).toEqual([]);
  const [fit, kind] = cells(t)[0];
  expect(fit.children!.map((c) => c.properties?.className ?? c.value)).toEqual([['docs-fit'], ' ', ['docs-fit-note']]);
  expect(fit.children![0].properties?.dataTone).toBe('good');
  expect(kind.children).toEqual([text('Archive, Package')]);
  expect(t.properties?.className).toBeUndefined();
});

test('a long table with a fit column becomes filterable cards with facet chips', () => {
  const rows = Array.from({ length: SEARCHABLE_TABLE_MIN_ROWS }, (_, i) => [`.e${i}`, i % 2 ? 'Poor' : 'Good', i % 2 ? 'Games' : 'Games, Mobile']);
  const t = table(['Extension', 'Delta fit', 'Industry'], rows);
  expect(decorateTable(t)).toEqual([{ column: 2, name: 'Industry', values: ['Games', 'Mobile'] }]);
  expect(t.properties?.className).toEqual(['docs-table-filterable', 'docs-table-cards']);
  const [ext, , industry] = cells(t)[0];
  expect(ext.properties?.dataCol).toBe('extension');
  expect(industry.properties?.dataValues).toBe('Games|Mobile');
  expect(industry.children!.filter((c) => c.tagName === 'span')).toHaveLength(2);
});

test('rowRank puts extension matches first, and nothing moves without a filter', () => {
  expect(rowRank('.tar.gz, .tgz', 'gz')).toBe(0);
  expect(rowRank('.apk', 'gz')).toBe(1);
  expect(rowRank('.apk', '  ')).toBe(1);
});

test('the note of a type off the built-in list reads "off by default"', () => {
  const t = table(['Delta fit'], [['Depends — add it']]);
  decorateTable(t);
  const parts = cells(t)[0][0].children!;
  expect(parts[parts.length - 1].children).toEqual([text('off by default')]);
});

describe('decorateTable header', () => {
  test('drops a header row whose cells are all empty', () => {
    const t = table(['', ''], [['a', 'b']]);
    decorateTable(t);
    expect(t.children!.some((c) => c.tagName === 'thead')).toBe(false);
  });

  test('keeps a header row that names a column', () => {
    const t = table(['Name', ''], [['a', 'b']]);
    decorateTable(t);
    expect(t.children!.some((c) => c.tagName === 'thead')).toBe(true);
  });
});
