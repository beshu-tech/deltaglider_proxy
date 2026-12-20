/**
 * Source guards for the kit's configuration (src/kit/tokens.css): kit.css and
 * next.css read only --kit-* handles, so one block configures the kit and the
 * kit does not know this application's token names.
 */
import { readdirSync, readFileSync } from 'node:fs';
import { join } from 'node:path';
import { expect, test } from 'vitest';
import { KIT_HANDLES, kitThemeCss } from '../kit/theme';

const SRC = join(__dirname, '..');
const strip = (css: string) => css.replace(/\/\*[\s\S]*?\*\//g, '');
const read = (rel: string) => readFileSync(join(SRC, rel), 'utf8');

const TOKENS = read('kit/tokens.css');
const SHEETS = ['kit/kit.css', 'next/next.css'].map((rel) => [rel, read(rel)] as const);

/** Pure: the custom properties a stylesheet declares, in order. */
function declaredProps(css: string): string[] {
  return [...strip(css).matchAll(/(^|[^\w-])(--[a-z][\w-]*)\s*:/g)].map((m) => m[2]);
}
/** Pure: the custom properties a stylesheet reads. */
function readProps(css: string): string[] {
  return [...strip(css).matchAll(/var\((--[a-z][\w-]*)/g)].map((m) => m[1]);
}
/** Pure: kit rules that read a non-kit var or set a radius from a literal, one line each. */
function handleViolations(rel: string, css: string): string[] {
  const out: string[] = [];
  for (const name of readProps(css)) if (!name.startsWith('--kit-')) out.push(`${rel}: reads ${name}`);
  for (const name of declaredProps(css)) out.push(`${rel}: declares ${name}`);
  for (const m of strip(css).matchAll(/border(?:-[a-z]+)*-radius\s*:\s*([^;]+);/g)) {
    if (m[1].replace(/var\(--kit-radius[\w-]*\)/g, '').replace(/\b0\b/g, '').trim() !== '') out.push(`${rel}: border-radius: ${m[1].trim()}`);
  }
  return out;
}

test('kit.css and next.css read only --kit-* handles, and set every radius from them', () => {
  expect(SHEETS.flatMap(([rel, css]) => handleViolations(rel, css))).toEqual([]);
});

test('the checker sees palette vars, fonts, radius literals and stray declarations', () => {
  const css = '.a { color: var(--dg-text-primary); font-family: var(--font-ui); border-radius: 4px; border-top-left-radius: var(--kit-radius) 50%; } :root { --kit-x: 1px; } .b { border-radius: var(--kit-radius-lg) var(--kit-radius-lg) 0 0; }';
  expect(handleViolations('x.css', css)).toEqual([
    'x.css: reads --dg-text-primary',
    'x.css: reads --font-ui',
    'x.css: declares --kit-x',
    'x.css: border-radius: 4px',
    'x.css: border-radius: var(--kit-radius) 50%',
  ]);
});

test('tokens.css is one :root block with no palette literal', () => {
  expect([...strip(TOKENS).matchAll(/([^{}]+)\{/g)].map((m) => m[1].trim())).toEqual([':root']);
  expect(strip(TOKENS)).not.toMatch(/#[0-9a-fA-F]{3,8}\b|(rgb|hsl)a?\(/);
});

test('every --kit-* the kit reads is declared in tokens.css, and every token there is read', () => {
  const declared = new Set(declaredProps(TOKENS));
  const reads = new Set([...SHEETS.flatMap(([, css]) => readProps(css)), ...readProps(TOKENS)]);
  expect([...reads].filter((n) => n.startsWith('--kit-') && !declared.has(n))).toEqual([]);
  expect([...declared].filter((n) => !reads.has(n))).toEqual([]);
});

test('the base handles of tokens.css are KIT_HANDLES, and only theme.css re-maps a derived token', () => {
  const base = declaredProps(TOKENS.split('/* Derived')[0]);
  expect(base).toEqual(Object.values(KIT_HANDLES));
  const others = readdirSync(SRC, { recursive: true, encoding: 'utf8' })
    .filter((f) => f.endsWith('.css') && !f.endsWith('tokens.css'))
    .flatMap((f) => declaredProps(read(f)).filter((n) => n.startsWith('--kit-')).map((n) => `${f}: ${n}`));
  // xp and editorial dark draw their own focus colour, and dark ink a lighter placeholder (theme.css).
  expect(others).toEqual(['theme.css: --kit-focus-ring', 'theme.css: --kit-placeholder']);
});

// The app-wide :focus-visible rule (theme.css) wins with !important, so it reads the kit ring on every kit surface.
test('theme.css draws the focus ring in --kit-focus-ring on the page and on every portal surface of the kit', () => {
  const theme = strip(read('theme.css'));
  const mapped = [...theme.matchAll(/([^{}]+)\{\s*--focus-ring:\s*var\(--kit-focus-ring\);\s*\}/g)].flatMap((m) => m[1].split(',').map((x) => x.trim()));
  expect(mapped.sort()).toEqual(['.kit-popover', '.kit-scrim', '.kit-toast-region', '.next-app']);
  expect(theme).toMatch(/:focus-visible[^{]*\{[^}]*outline:[^;]*var\(--focus-ring\)/);
});

test('kitThemeCss writes the handles given, in KIT_HANDLES order, and refuses a value that escapes the rule', () => {
  expect(kitThemeCss({ radius: '0', accent: 'rebeccapurple' })).toBe(':root { --kit-accent: rebeccapurple; --kit-radius: 0; }');
  expect(kitThemeCss({ font: 'serif' }, ':root[data-x]')).toBe(':root[data-x] { --kit-font: serif; }');
  expect(() => kitThemeCss({ accent: 'red; } body { display: none' })).toThrow(/bad value for accent/);
  expect(() => kitThemeCss({ accent: ' ' })).toThrow();
});
