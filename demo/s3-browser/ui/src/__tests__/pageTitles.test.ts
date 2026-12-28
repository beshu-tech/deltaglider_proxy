// R46-2: a section editor names its page through PAGE_TITLES, the same map as the sidebar.
import { readFileSync, readdirSync } from 'node:fs';
import { join } from 'node:path';
import { expect, test } from 'vitest';
import { ADMIN_IA } from '../components/adminNavigation';
import { PAGE_TITLES } from '../fieldLabels';

const SRC = join(__dirname, '..');
const sources = readdirSync(SRC, { recursive: true, encoding: 'utf8' })
  .filter((f) => /\.(ts|tsx)$/.test(f) && !f.includes('__tests__'))
  .map((f) => ({ file: f, text: readFileSync(join(SRC, f), 'utf8') }));

test('every page title is the label of a sidebar entry', () => {
  const labels = ADMIN_IA.flatMap((g) => g.entries.map((e) => e.label));
  for (const [key, title] of Object.entries(PAGE_TITLES)) expect(labels, key).toContain(title);
});

test('no sidebar label of a section page is written as a literal', () => {
  const nav = sources.find((s) => s.file === 'components/adminNavigation.tsx')!.text;
  for (const title of Object.values(PAGE_TITLES)) expect(nav, title).not.toContain(`label: '${title}'`);
});

test('flatSpec and rulesMerge name their page through the map', () => {
  const hits = sources
    .filter((s) => s.file !== 'draftMerge.ts' && s.file !== 'components/jobs/rulesMerge.ts')
    .flatMap((s) => [...s.text.matchAll(/\bflatSpec<[^>]*>\(\s*([^,)]*)/g)].map((m) => `${s.file}: ${m[1]}`))
    .filter((h) => !/PAGE_TITLES\./.test(h));
  expect(hits).toEqual([]);
});
