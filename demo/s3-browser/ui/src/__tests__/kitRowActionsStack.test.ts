/** R59-3: below the phone width a row with two actions puts them under the label. */
import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { expect, test } from 'vitest';

const css = readFileSync(join(__dirname, '..', 'kit/kit.css'), 'utf8').replace(/\/\*[\s\S]*?\*\//g, '');
const phone = css.slice(css.indexOf('@media (max-width: 599px)', css.indexOf('.kit-row__action {')));

test('a row with two actions wraps; its label and its actions take the full width', () => {
  expect(phone).toMatch(/\.kit-row:has\(> \.kit-row__action > :nth-child\(2\)\)\s*\{\s*flex-wrap:\s*wrap/);
  expect(phone).toMatch(/\.kit-row:has\(> \.kit-row__action > :nth-child\(2\)\) > \.kit-row__text\s*\{\s*flex:\s*1 1 100%/);
  expect(phone).toMatch(/\.kit-row:has\(> \.kit-row__action > :nth-child\(2\)\) > \.kit-row__action\s*\{\s*flex:\s*1 1 100%/);
});
