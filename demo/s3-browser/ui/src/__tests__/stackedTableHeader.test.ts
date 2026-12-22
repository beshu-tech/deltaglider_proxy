/**
 * R12-4: a stacked table (a phone) shows each row as a card. Its header row labels nothing there, so the
 * header is out of sight; it stays in the page for a screen reader and shows while a sort button has focus.
 */
import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { expect, test } from 'vitest';

const css = readFileSync(join(__dirname, '../kit/kit.css'), 'utf8');
const phoneBlock = css.slice(css.indexOf('/* A stacked table on a phone'));

/** The declarations of the first rule with this exact selector in the phone block. */
function rule(selector: string): string {
  const at = phoneBlock.indexOf(`${selector} {`);
  expect(at, `rule ${selector}`).toBeGreaterThan(-1);
  return phoneBlock.slice(at, phoneBlock.indexOf('}', at));
}

test('the header row of a stacked table is hidden from sight but not from a screen reader', () => {
  const hidden = rule('.kit-table--stack thead');
  expect(hidden).toMatch(/position:\s*absolute/);
  expect(hidden).toMatch(/clip-path:\s*inset\(50%\)/);
  expect(hidden).not.toMatch(/display:\s*none/);
});

test('the header row of a stacked table shows while a sort button in it has focus', () => {
  expect(rule('.kit-table--stack thead:focus-within')).toMatch(/position:\s*static/);
});
