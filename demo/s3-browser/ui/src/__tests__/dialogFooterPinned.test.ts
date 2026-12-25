// R27-3: a dialog taller than the window keeps its buttons in view. The browser check is e2e/qa-dialog-footer-r27.spec.ts.
import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { expect, test } from 'vitest';

const read = (f: string) => readFileSync(join(__dirname, '..', f), 'utf8').replace(/\/\*[\s\S]*?\*\//g, '');
const KIT = read('kit/kit.css');
const THEME = read('theme.css');

/** The declarations of the rule whose selector is `selector` (a `:is(a, b)` list is one selector). */
function rule(css: string, selector: string): string {
  for (const m of css.matchAll(/(?:^|\n)([^{}\n][^{}]*)\{([^}]*)\}/g)) {
    if (m[1].trim() === selector) return m[2];
  }
  return '';
}

// Every dialog surface of both interfaces: the rule that pins its buttons.
const MEMBERS: [string, string, string, RegExp][] = [
  ['next: confirm and message dialog (the shared confirm host, every tick dialog)', KIT, '.kit-dialog', /overflow:\s*hidden/],
  ['next: confirm dialog body scrolls', KIT, '.kit-dialog__content', /overflow:\s*auto/],
  ['next: confirm dialog buttons keep their size', KIT, '.kit-dialog__buttons', /flex:\s*none/],
  ['next: action dialog (buttons in its header bar)', KIT, '.kit-adialog', /overflow:\s*hidden/],
  ['next: action dialog body scrolls', KIT, '.kit-adialog__content', /overflow:\s*auto/],
  ['classic: dialog footer (Modal, GuardedModal)', THEME, '.ant-modal-container :is(.ant-modal-footer, .ant-modal-confirm-btns)', /position:\s*sticky[\s\S]*bottom:\s*0/],
];

test.each(MEMBERS)('%s', (_name, css, selector, declaration) => {
  expect(rule(css, selector)).toMatch(declaration);
});

test('a pinned classic footer has a fill of its own', () => {
  expect(rule(THEME, '.ant-modal-container :is(.ant-modal-footer, .ant-modal-confirm-btns)')).toMatch(/background-color:\s*var\(--/);
});
