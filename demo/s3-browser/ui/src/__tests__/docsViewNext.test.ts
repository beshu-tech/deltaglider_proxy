import { expect, test } from 'vitest';
import { buildDocIndex, searchDocs } from '../docSearchIndex';
import { buildDocsBundle } from '../docsBundle';
import { groupStart, hitsStatus } from '../docsView';
import { docHref, docsPaletteSections, docsTreeGroups } from '../next/docsView';

const bundle = buildDocsBundle({
  manifest: {
    groups: [{ id: 'Start here', tagline: 'Lessons.' }, { id: 'Reference', tagline: 'Facts.' }],
    docs: [
      { path: 'readme', group: 'Start here', order: 0 },
      { path: 'faq', group: 'Start here', order: 1 },
      { path: 'reference/configuration', group: 'Reference', order: 0 },
    ],
  },
  docs: [
    { path: 'readme', content: '# DeltaGlider Proxy\nintro' },
    { path: 'faq', content: '# Common questions\n## Why deltas\nxdelta3 stores only the change' },
    { path: 'reference/configuration', content: '# Configuration\n## Listener\nlisten_addr' },
  ],
});

test('a doc address carries the interface flag', () => {
  expect(docHref('faq')).toBe('/_/docs/faq?ui=next');
  expect(docHref()).toBe('/_/docs?ui=next');
});

test('the search finds a doc by its title, a heading or its text, and says how many', () => {
  const index = buildDocIndex(bundle.docs);
  expect(searchDocs(index, bundle.docs, 'common').map((h) => h.docId)).toEqual(['faq']);
  expect(searchDocs(index, bundle.docs, 'listener').map((h) => h.docId)).toEqual(['reference-configuration']);
  expect(searchDocs(index, bundle.docs, 'xdelta3 change')[0]?.snippet).toContain('xdelta3');
  expect(searchDocs(index, bundle.docs, '  ')).toEqual([]);
  expect(hitsStatus([])).toBe('0 results');
  expect(hitsStatus(searchDocs(index, bundle.docs, 'common'))).toBe('1 result');
});

test('the palette lists each hit with a flagged link; no hit, no section', () => {
  const index = buildDocIndex(bundle.docs);
  const [section] = docsPaletteSections(searchDocs(index, bundle.docs, 'common'));
  expect(section.items.map((i) => i.href)).toEqual(['/_/docs/faq?ui=next']);
  expect(docsPaletteSections([])).toEqual([]);
});

test('the sidebar has one category for each non-empty group, in order, with flagged links', () => {
  const grouped = new Map(bundle.groups.map((g) => [g, bundle.docs.filter((d) => d.group === g)]));
  grouped.set('Empty', []);
  const groups = docsTreeGroups(grouped);
  expect(groups.map((g) => g.category)).toEqual(['Start here', 'Reference']);
  expect(groups.flatMap((g) => g.rows.map((r) => r.href)).every((h) => h.endsWith('?ui=next'))).toBe(true);
});

test('a group starts at its first doc that is not the README', () => {
  expect(groupStart(bundle.docs.filter((d) => d.group === 'Start here'))?.id).toBe('faq');
  expect(groupStart([])).toBeUndefined();
});
