/** R43-1: a status line wraps and never sets the page width; only a table cell keeps one line. */
import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { expect, test } from 'vitest';

const css = readFileSync(join(__dirname, '..', 'kit/kit.css'), 'utf8').replace(/\/\*[\s\S]*?\*\//g, '');
const rule = (selector: string) => {
  const m = css.match(new RegExp(`(?:^|\\})\\s*${selector.replace(/[.[\]'=]/g, '\\$&')}\\s*\\{([^}]*)\\}`));
  return m ? m[1] : '';
};

test('.kit-status wraps long text by default', () => {
  const body = rule('.kit-status');
  expect(body).not.toMatch(/white-space:\s*nowrap/);
  expect(body).toMatch(/overflow-wrap:\s*anywhere/);
  expect(body).toMatch(/min-width:\s*0/);
});

test('no rule widens .kit-status outside a table cell', () => {
  const nowrapSelectors = [...css.matchAll(/([^{}]+)\{[^}]*white-space:\s*nowrap[^}]*\}/g)].map((m) => m[1].trim()).filter((s) => /kit-status/.test(s));
  expect(nowrapSelectors.filter((s) => !/kit-table__cell/.test(s))).toEqual([]);
});
