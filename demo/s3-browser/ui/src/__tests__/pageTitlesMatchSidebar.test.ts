import { readdirSync, readFileSync } from 'node:fs';
import { join } from 'node:path';
import { expect, test } from 'vitest';
import { ADMIN_IA, type SidebarEntry } from '../components/adminNavigation';
import { settingsGroups, titleCase } from '../next/settingsNav';

const leaves = (es: SidebarEntry[]): SidebarEntry[] => es.flatMap((e) => [e, ...leaves(e.children ?? [])]);
const dir = join(__dirname, '..', 'next');
const source = readdirSync(dir)
  .filter((f) => /Page\.tsx$/.test(f))
  .map((f) => readFileSync(join(dir, f), 'utf8'))
  .join('\n');

test('titleCase keeps small words down and the ampersand', () => {
  expect(titleCase('Credentials & mode')).toBe('Credentials & Mode');
  expect(titleCase('Audit log')).toBe('Audit Log');
  expect(titleCase('Request rule tester')).toBe('Request Rule Tester');
});

test('every sidebar row of the new interface is its page title, word for word', () => {
  const rows = settingsGroups().flatMap((g) => g.rows.map((r) => r.label));
  expect(rows).toContain('Audit Log');
  for (const e of leaves(ADMIN_IA.flatMap((g) => g.entries))) {
    if (e.path === 'dashboard') continue;
    const title = titleCase(e.label).replace(/&/g, '&amp;');
    const literal = new RegExp(`(title="${title}"|title: '${title}'|>${title}</h1>|>${title.replace('&amp;', '&')}</h1>)`);
    expect(source, e.path).toMatch(literal);
  }
});
