/**
 * Source guards for the kit (src/kit/kit.css) and the screens on it
 * (src/next/next.css): spacing is on the SPACE scale and every z-index is a
 * Z value, like the inline styles of src/components (layoutTokens.test.ts).
 */
import { readdirSync, readFileSync } from 'node:fs';
import { join } from 'node:path';
import { expect, test } from 'vitest';
import { SPACING_SCALE } from '../components/shared-styles';
import { Z } from '../theme';

const SHEETS = ['kit/kit.css', 'next/next.css'].map((rel) => [rel, readFileSync(join(__dirname, '..', rel), 'utf8')] as const);

/** Off-scale values with a reason: `<sheet>: <declaration>`. */
const EXCEPTIONS = new Set([
  // A bucket row's name starts under its backend's label: 12 padding + 16 icon + 8 gap.
  'kit/kit.css: padding-inline-start: 36px',
  // The left edge of a Settings column: where a 720 px (or 1140 px) column starts when centred; these are widths, not spacing.
  'next/next.css: margin-inline: max(0px, calc((100% - 720px) / 2)) 0',
  'next/next.css: margin-inline: max(0px, calc((100% - 1140px) / 2)) 0',
]);

test('kit spacing (padding, margin, gap) is on the SPACE scale', () => {
  const allowed = new Set(SPACING_SCALE);
  const off: string[] = [];
  for (const [rel, css] of SHEETS) {
    for (const m of css.matchAll(/\b((?:padding|margin|gap|row-gap|column-gap)[a-z-]*):\s*([^;]+);/g)) {
      const decl = `${rel}: ${m[1]}: ${m[2].trim()}`;
      if (EXCEPTIONS.has(decl)) continue;
      for (const px of m[2].matchAll(/-?(\d+(?:\.\d+)?)px/g)) {
        if (!allowed.has(Number(px[1]))) off.push(decl);
      }
    }
  }
  expect(off).toEqual([]);
});

test('every kit z-index is a Z value', () => {
  const allowed = new Set<number>(Object.values(Z));
  const off: string[] = [];
  for (const [rel, css] of SHEETS) {
    for (const m of css.matchAll(/z-index:\s*([^;]+);/g)) {
      if (!allowed.has(Number(m[1].trim()))) off.push(`${rel}: z-index: ${m[1].trim()}`);
    }
  }
  expect(off).toEqual([]);
});

// A selected or checked control keeps its box: a thicker border or another size moves its label.
test('a selected-state rule never changes a size, a border width or a padding', () => {
  const off: string[] = [];
  for (const [rel, css] of SHEETS) {
    for (const m of css.replace(/\/\*[\s\S]*?\*\//g, '').matchAll(/([^{}]*\[data-(?:selected|indeterminate)\][^{}]*)\{([^}]*)\}/g)) {
      for (const d of m[2].matchAll(/(?:^|;)\s*((?:border(?:-[a-z]+)?|width|height|padding[a-z-]*|margin[a-z-]*)\s*:[^;]+)/g)) {
        if (/^border(-[a-z]+)?-color\s*:/.test(d[1]) || /^border-color/.test(d[1])) continue;
        if (/^border(?:-[a-z]+)?\s*:/.test(d[1]) || /^(width|height|padding|margin)/.test(d[1])) off.push(`${rel}: ${m[1].trim().replace(/\s+/g, ' ')} { ${d[1].trim()} }`);
      }
    }
  }
  expect(off).toEqual([]);
});

/** Selectors of rules that open inside another style rule (only at-rules may hold rules here). */
export function nestedRules(css: string): string[] {
  const text = css.replace(/\/\*[\s\S]*?\*\//g, '');
  const stack: string[] = [];
  const nested: string[] = [];
  let start = 0;
  for (let i = 0; i < text.length; i++) {
    if (text[i] === '{') {
      const head = text.slice(start, i).split(';').pop()!.trim();
      if (stack.length > 0 && !stack[stack.length - 1].startsWith('@')) nested.push(head);
      stack.push(head);
      start = i + 1;
    } else if (text[i] === '}') {
      stack.pop();
      start = i + 1;
    }
  }
  return nested;
}

test('no kit rule opens inside another rule (an insert in the middle of a rule breaks both)', () => {
  expect(nestedRules('.a { color: red; .b { color: blue; } }')).toEqual(['.b']);
  expect(nestedRules('@media (pointer: coarse) { .a { color: red; } }')).toEqual([]);
  for (const [rel, css] of SHEETS) expect(nestedRules(css), rel).toEqual([]);
});

/** A rule that sets a height under 44 px, with the reason it needs no coarse-pointer override. */
const SMALL_HEIGHT_EXEMPT: Record<string, string> = {
  '.kit-sr-only': 'visually hidden',
  '.kit-icon': 'a glyph inside a control',
  '.kit-btn--pill': 'also a .kit-btn: the .kit-btn coarse rule applies',
  '.kit-checkbox__box': 'the box inside .kit-checkbox, which is the 44 px target',
  '.kit-checkbox__box .kit-icon': 'a glyph inside the box',
  '.kit-menu__sep': 'a rule line, not a control',
  '.kit-palette__input': 'fills .kit-palette__field, which is the 44 px target on touch',
  '.kit-spinner__ring': 'an animation, not a control',
  ".kit-switcher__link[aria-current='page']::after": 'the indicator bar inside the link, which is the 44 px target on touch',
  '.kit-switch': 'the track inside a .kit-row, which is 44 px',
  '.kit-switch__knob': 'the knob inside the track',
  '.kit-radio__dot': 'the dot inside its row',
  '.kit-meter__bar': 'a gauge, not a control',
  '.kit-chart__key::before': 'a legend swatch',
  '.kit-legend__item::before': 'a legend swatch',
  '.kit-split__bar': 'a gauge, not a control',
};

/** The style rules of a sheet: selector, body and the at-rule heads around them. */
export function styleRules(css: string): { selector: string; body: string; at: string[] }[] {
  const text = css.replace(/\/\*[\s\S]*?\*\//g, '');
  const stack: { head: string; start: number }[] = [];
  const rules: { selector: string; body: string; at: string[] }[] = [];
  let from = 0;
  for (let i = 0; i < text.length; i++) {
    if (text[i] === '{') {
      stack.push({ head: text.slice(from, i).split(';').pop()!.trim(), start: i + 1 });
      from = i + 1;
    } else if (text[i] === '}') {
      const top = stack.pop()!;
      const body = text.slice(top.start, i);
      if (!top.head.startsWith('@') && !body.includes('{')) rules.push({ selector: top.head.replace(/\s+/g, ' '), body, at: stack.map((s) => s.head) });
      from = i + 1;
    }
  }
  return rules;
}

/** The rules of `css` that set a height under 44 px and have no coarse-pointer rule for the same selector. */
export function smallTargets(css: string, exempt: Record<string, string>): string[] {
  const rules = styleRules(css);
  const px = (body: string, prop: string) => [...body.matchAll(new RegExp(`(?:^|;)\\s*${prop}\\s*:\\s*(\\d+)px`, 'g'))].map((m) => Number(m[1]));
  const coarse = (selector: string) =>
    rules.some((r) => r.at.some((a) => /pointer:\s*coarse/.test(a)) && r.selector.split(',').some((s) => s.trim() === selector) && px(r.body, 'min-height').some((n) => n >= 44));
  const off: string[] = [];
  for (const r of rules) {
    if (r.at.length > 0) continue;
    for (const selector of r.selector.split(',').map((s) => s.trim())) {
      if (exempt[selector] !== undefined) continue;
      const small = [...px(r.body, 'min-height'), ...px(r.body, 'height')].some((n) => n < 44);
      if (small && !coarse(selector)) off.push(selector);
    }
  }
  return off;
}

test('a kit rule with a height under 44 px has a coarse-pointer rule or an exemption with a reason', () => {
  expect(smallTargets('.a { min-height: 32px; }', {})).toEqual(['.a']);
  expect(smallTargets('.a { min-height: 32px; } @media (pointer: coarse) { .a, .b { min-height: 44px; } }', {})).toEqual([]);
  expect(smallTargets('.a { height: 8px; }', { '.a': 'a bar' })).toEqual([]);
  // A coarse rule that stays under 44 px is no fix.
  expect(smallTargets('.a { min-height: 32px; } @media (pointer: coarse) { .a { min-height: 40px; } }', {})).toEqual(['.a']);
  const [, css] = SHEETS[0];
  expect(smallTargets(css, SMALL_HEIGHT_EXEMPT)).toEqual([]);
  for (const [selector, reason] of Object.entries(SMALL_HEIGHT_EXEMPT)) {
    expect(reason, selector).not.toBe('');
    expect(styleRules(css).some((r) => r.selector.split(',').some((s) => s.trim() === selector)), `${selector} is no longer in kit.css: drop the exemption`).toBe(true);
  }
});

// A visually hidden input is absolute: on an unpositioned root it sits at the page's edge, and focusing it scrolls the whole page.
test('the root of every kit switch, checkbox and radio is positioned', () => {
  const dir = join(__dirname, '..');
  const roots = new Set<string>();
  for (const rel of ['kit/BoxedList.tsx', 'kit/Checkbox.tsx', 'kit/Field.tsx']) {
    for (const m of readFileSync(join(dir, rel), 'utf8').matchAll(/<(?:RacSwitch|RacCheckbox|Radio)\b[^\n]*?className="([^"]+)"/g)) {
      for (const cls of m[1].split(/\s+/)) if (cls.startsWith('kit-') && !cls.startsWith('kit-row')) roots.add(`.${cls}`);
      if (m[1].includes('kit-row--')) roots.add(`.${m[1].split(/\s+/).find((c) => c.startsWith('kit-row--'))}`);
    }
  }
  expect([...roots].length).toBeGreaterThanOrEqual(4);
  const positioned = new Set(styleRules(SHEETS[0][1]).filter((r) => r.at.length === 0 && /(?:^|;)\s*position\s*:\s*relative\b/.test(r.body)).flatMap((r) => r.selector.split(',').map((x) => x.trim())));
  expect([...roots].filter((r) => !positioned.has(r))).toEqual([]);
});

// A phone is touched even when the pointer reports fine (a narrow desktop window, a headless run): the checkbox target is 44 px there.
test('a checkbox is a 44 px target at phone width, in a table cell too', () => {
  const rules = styleRules(SHEETS[0][1]).filter((r) => r.at.some((a) => /max-width:\s*599px/.test(a)));
  const body = (selector: string) => rules.filter((r) => r.selector.split(',').some((x) => x.trim() === selector)).map((r) => r.body).join(';');
  expect(body('.kit-checkbox')).toMatch(/min-width:\s*44px/);
  expect(body('.kit-checkbox')).toMatch(/min-height:\s*44px/);
  expect(body('.kit-table__cell--control > .kit-checkbox')).toMatch(/width:\s*100%/);
  // The row grows with the target: 44 px + 2 × 8 px padding + the 1 px rule.
  expect(body('.kit-table tbody .kit-table__row')).toMatch(/height:\s*61px/);
});

// The grid gives the title what the sides leave: a side that may shrink to nothing lets a long name run under the icons.
test('the top bar sides never shrink below their controls', () => {
  const bar = styleRules(SHEETS[0][1]).find((r) => r.selector === '.kit-topbar' && r.at.length === 0);
  expect(bar?.body).toMatch(/grid-template-columns:\s*minmax\(max-content,\s*1fr\)\s+minmax\(0,\s*auto\)\s+minmax\(max-content,\s*1fr\)/);
});

// R8-1: a popover that sizes itself against the whole viewport lands under a fixed bar; Menu.tsx is the one place that bounds it.
test('only the kit menu opens a react-aria Popover (it keeps clear of the fixed bars)', () => {
  const walk = (dir: string): string[] =>
    readdirSync(dir, { withFileTypes: true }).flatMap((e) => (e.isDirectory() ? walk(join(dir, e.name)) : /\.tsx$/.test(e.name) ? [join(dir, e.name)] : []));
  const users = walk(join(__dirname, '..'))
    .filter((f) => !f.includes('__tests__') && /import\s*\{[^}]*\bPopover\b[^}]*\}\s*from\s*'react-aria-components'/.test(readFileSync(f, 'utf8')))
    .map((f) => f.slice(join(__dirname, '..').length + 1));
  expect(users).toEqual(['kit/Menu.tsx']);
  expect(readFileSync(join(__dirname, '..', 'kit/Menu.tsx'), 'utf8')).toContain('boundaryElement={bounds}');
});

// R9-1: an absolute child (.kit-sr-only) of an unpositioned scroller belongs to the page, so it lengthens the document and leaves a blank area.
test('every scroll container of the kit and the screens is positioned', () => {
  const unpositioned: string[] = [];
  for (const [rel, css] of SHEETS) {
    const rules = styleRules(css);
    for (const r of rules) {
      if (!/(?:^|;)\s*overflow(?:-[xy])?\s*:\s*(?:auto|scroll)\b/.test(r.body)) continue;
      for (const sel of r.selector.split(',').map((s) => s.trim())) {
        const positioned = rules.some((o) => o.selector.split(',').some((s) => s.trim() === sel) && /(?:^|;)\s*position\s*:\s*(?:relative|absolute|fixed|sticky)\b/.test(o.body));
        if (!positioned) unpositioned.push(`${rel}: ${sel}`);
      }
    }
  }
  expect(unpositioned).toEqual([]);
});
