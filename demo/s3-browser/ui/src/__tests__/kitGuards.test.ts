/**
 * Source guards for the kit (src/kit/kit.css) and the screens on it
 * (src/next/next.css): spacing is on the SPACE scale and every z-index is a
 * Z value, like the inline styles of src/components (layoutTokens.test.ts).
 */
import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { expect, test } from 'vitest';
import { SPACING_SCALE } from '../components/shared-styles';
import { Z } from '../theme';

const SHEETS = ['kit/kit.css', 'next/next.css'].map((rel) => [rel, readFileSync(join(__dirname, '..', rel), 'utf8')] as const);

/** Off-scale values with a reason: `<sheet>: <declaration>`. */
const EXCEPTIONS = new Set([
  // A bucket row's name starts under its backend's label: 12 padding + 16 icon + 8 gap.
  'kit/kit.css: padding-inline-start: 36px',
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
