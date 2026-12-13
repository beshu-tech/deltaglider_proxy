// A kit placeholder reads as a hint, not a value: weaker than entered text, and still 4.5:1 on its field, in every theme.
import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { expect, test } from 'vitest';
import { meetsAA, parseColor, ratio } from '../test/contrastMath';
import { ALL_THEMES } from '../test/themes';

const TOKENS = readFileSync(join(__dirname, '..', 'kit', 'tokens.css'), 'utf8');
const KIT = readFileSync(join(__dirname, '..', 'kit', 'kit.css'), 'utf8') + readFileSync(join(__dirname, '..', 'next', 'next.css'), 'utf8');

/** The share of --kit-text in the placeholder mix (the rest is the surface). */
function textShare(): number {
  const m = /--kit-placeholder:\s*color-mix\(in srgb, var\(--kit-text\) (\d+)%, var\(--kit-surface\)\);/.exec(TOKENS);
  if (!m) throw new Error('tokens.css: --kit-placeholder is not a mix of --kit-text and --kit-surface');
  return Number(m[1]) / 100;
}

const mix = (a: string, b: string, share: number) => {
  const [x, y] = [parseColor(a), parseColor(b)];
  return `rgb(${[0, 1, 2].map((i) => Math.round(x[i] * share + y[i] * (1 - share))).join(', ')})`;
};

for (const { name, colors: c } of ALL_THEMES) {
  test(`${name}: the placeholder reaches 4.5:1 on every field and is weaker than the text`, () => {
    const ph = mix(c.TEXT_PRIMARY, c.BG_CARD, textShare());
    for (const bg of [c.BG_CARD, c.BG_BASE, c.BG_ELEVATED]) expect(meetsAA(ratio(ph, bg)), `${ph} on ${bg}`).toBe(true);
    expect(ratio(ph, c.TEXT_PRIMARY), `${ph} against ${c.TEXT_PRIMARY}`).toBeGreaterThanOrEqual(2);
  });
}

test('every kit text field draws its placeholder with --kit-placeholder', () => {
  for (const field of ['.kit-erow__input', '.kit-field__control', '.next-filter input']) {
    expect(KIT, field).toMatch(new RegExp(`${field.replace('.', '\\.')}::placeholder[^{]*\\{[^}]*color: var\\(--kit-placeholder\\)`));
  }
});
