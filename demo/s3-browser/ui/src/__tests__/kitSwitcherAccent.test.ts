// The active view-switcher tab is drawn in the accent, at 4.5:1 on its own tint, in every theme.
import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { expect, test } from 'vitest';
import { flatten, meetsAA, parseColor, ratio } from '../test/contrastMath';
import { ALL_THEMES } from '../test/themes';

const read = (...p: string[]) => readFileSync(join(__dirname, '..', ...p), 'utf8');
const KIT = read('kit', 'kit.css');
const TOKENS = read('kit', 'tokens.css');

/** The declarations of the first rule whose selector is exactly `selector`. */
function rule(selector: string): string {
  const m = new RegExp(`(?:^|\\n)${selector.replace(/[.[\]'()*]/g, '\\$&')} \\{([^}]*)\\}`).exec(KIT);
  if (!m) throw new Error(`kit.css: no rule ${selector}`);
  return m[1];
}

/** The accent share of --kit-accent-soft (the active tab's tint; the rest is transparent). */
function softShare(): number {
  const m = /--kit-accent-soft:\s*color-mix\(in srgb, var\(--kit-accent\) (\d+)%, transparent\);/.exec(TOKENS);
  if (!m) throw new Error('tokens.css: --kit-accent-soft is not an accent mix');
  return Number(m[1]) / 100;
}

const ACTIVE = ".kit-switcher__link[aria-current='page']";

test('the active tab takes its ink and its indicator from the accent token, over the soft accent tint', () => {
  const body = rule(ACTIVE);
  expect(body).toMatch(/color:\s*var\(--kit-accent\)/);
  expect(body).toMatch(/background:\s*var\(--kit-accent-soft\)/);
  expect(rule(`${ACTIVE}::after`)).toMatch(/background:\s*var\(--kit-accent\)/);
});

test('the active tab, the hover and the rest differ in more than colour', () => {
  expect(rule(`${ACTIVE}::after`)).toMatch(/height:\s*2px/);
  expect(rule('.kit-switcher__link[data-hovered]')).not.toMatch(/--kit-accent/);
});

test('a hover over the active tab keeps it active (the active rule comes after the hover rule)', () => {
  expect(KIT.indexOf(ACTIVE + ' {')).toBeGreaterThan(KIT.indexOf('.kit-switcher__link[data-hovered] {'));
});

for (const { name, colors: c } of ALL_THEMES) {
  test(`${name}: the accent reaches 4.5:1 on the active tab's tint (both bars sit on the surface)`, () => {
    const [r, g, b] = parseColor(c.ACCENT_BLUE);
    const tint = `rgba(${r}, ${g}, ${b}, ${softShare()})`;
    const fails: string[] = [];
    for (const [sn, surface] of Object.entries({ BG_CARD: c.BG_CARD })) {
      const fill = flatten(tint, surface);
      const q = ratio(c.ACCENT_BLUE, fill);
      if (!meetsAA(q)) fails.push(`accent on tint on ${sn}: ${q.toFixed(2)}`);
    }
    expect(fails).toEqual([]);
  });

  test(`${name}: an inactive tab keeps 4.5:1 and differs from the active one`, () => {
    for (const surface of [c.BG_CARD]) expect(meetsAA(ratio(c.TEXT_SECONDARY, surface))).toBe(true);
    expect(c.TEXT_SECONDARY.toLowerCase()).not.toBe(c.ACCENT_BLUE.toLowerCase());
  });
}
