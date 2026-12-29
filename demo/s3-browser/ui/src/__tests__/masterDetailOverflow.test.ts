// R47-1: an inline overflow on the split beats the narrow-width rule in the CSS, so no phone could scroll the editor.
import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { expect, test } from 'vitest';

const DIR = join(__dirname, '..', 'components');
const tsx = readFileSync(join(DIR, 'MasterDetailPanel.tsx'), 'utf8');
const css = readFileSync(join(DIR, 'MasterDetailPanel.css'), 'utf8');

test('the split of the master-detail panel has no inline style', () => {
  expect(tsx).toMatch(/<div className="dg-md-split">/);
});

test('the narrow-width rule lets the split scroll', () => {
  const narrow = css.slice(css.indexOf('@container masterdetail'));
  expect(narrow).toMatch(/\.dg-md-split\s*\{[^}]*overflow:\s*auto/);
});
