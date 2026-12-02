// styleGuards.test.ts — source guards for the picture-book look (docs/dev/site-design-language.md).
// They fail when blur, a gradient, small running text, tight tracking, a low-contrast pair,
// a Google Fonts request or an undefined token comes back at one call site.
import { readFileSync, readdirSync, statSync } from 'node:fs';
import { join, relative } from 'node:path';
import { describe, expect, it } from 'vitest';

const SRC = join(__dirname, '..');
const ROOT = join(SRC, '..');

function files(dir: string, exts: string[]): string[] {
  return readdirSync(dir).flatMap((name) => {
    const p = join(dir, name);
    if (statSync(p).isDirectory()) return files(p, exts);
    return exts.some((e) => p.endsWith(e)) && !p.endsWith('.test.ts') ? [p] : [];
  });
}

/** The CSS of a file: a whole .css file, or the <style> blocks of a component. Comments removed. */
function cssOf(path: string): string {
  const text = readFileSync(path, 'utf8');
  const css = path.endsWith('.css')
    ? text
    : [...text.matchAll(/<style[^>]*>([\s\S]*?)<\/style>/g)].map((m) => m[1]).join('\n');
  return css.replace(/\/\*[\s\S]*?\*\//g, '');
}

const STYLED = files(SRC, ['.css', '.astro']);
const hits = (re: RegExp, css: (f: string) => string = cssOf) =>
  STYLED.flatMap((f) =>
    css(f)
      .split('\n')
      .flatMap((line, i) => (re.test(line) ? [`${relative(SRC, f)}:${i + 1}: ${line.trim()}`] : [])),
  );

/** Split a CSS value at top-level separators (outside parentheses). */
function topLevel(value: string, sep: RegExp): string[] {
  const out: string[] = [];
  let depth = 0;
  let cur = '';
  for (const ch of value) {
    if (ch === '(') depth++;
    if (ch === ')') depth--;
    if (depth === 0 && sep.test(ch)) {
      if (cur) out.push(cur);
      cur = '';
    } else cur += ch;
  }
  if (cur) out.push(cur);
  return out;
}

describe('no blur, no gradient, no glow', () => {
  it('uses no backdrop-filter, blur() or gradient()', () => {
    expect(hits(/backdrop-filter|blur\(|gradient\(|drop-shadow\(|text-shadow\s*:/)).toEqual([]);
  });

  it('gives every box-shadow a zero blur radius', () => {
    const offenders: string[] = [];
    for (const f of STYLED) {
      for (const m of cssOf(f).matchAll(/box-shadow\s*:\s*([^;}]+)/g)) {
        for (const shadow of topLevel(m[1], /,/)) {
          const lengths = topLevel(shadow, /\s/).filter((t) => /^-?[\d.]+(px|rem|em)?$/.test(t));
          if (lengths.length >= 3 && parseFloat(lengths[2]) !== 0) offenders.push(`${relative(SRC, f)}: ${shadow.trim()}`);
        }
      }
    }
    expect(offenders, 'a hard offset shadow has blur 0').toEqual([]);
  });
});

describe('type', () => {
  const PX = 16;
  // A length in px; em counts against the 17 px body, so 0.95em is 16 px.
  const px = (n: number, unit: string) => (unit === 'px' ? n : unit === 'em' ? n * 17 : n * PX);
  const lengths = (value: string) => [...value.matchAll(/(-?[\d.]+)(rem|px|em)\b/g)].map((m) => px(parseFloat(m[1]), m[2]));

  it('keeps every --fs-* token at 16 px or more', () => {
    const theme = readFileSync(join(SRC, 'styles/theme.css'), 'utf8');
    const tokens = [...theme.matchAll(/--(fs-[a-z0-9-]+)\s*:\s*([^;]+);/g)];
    expect(tokens.length).toBeGreaterThan(5);
    const small = tokens.filter(([, , v]) => lengths(v).some((s) => s < PX)).map(([, n]) => n);
    expect(small).toEqual([]);
  });

  it('sets no running text under 16 px', () => {
    const offenders: string[] = [];
    for (const f of STYLED) {
      for (const m of cssOf(f).matchAll(/(?<![\w-])font-size\s*:\s*([^;}]+)/g)) {
        const value = m[1].trim();
        const percent = value.match(/^([\d.]+)%$/);
        if (lengths(value).some((s) => s < PX) || (percent && parseFloat(percent[1]) < 100)) {
          offenders.push(`${relative(SRC, f)}: font-size: ${value}`);
        }
      }
    }
    expect(offenders).toEqual([]);
  });

  it('uses no negative letter-spacing', () => {
    const raw = (f: string) => readFileSync(f, 'utf8');
    expect(hits(/letter-spacing\s*:\s*-|letterSpacing\s*:\s*['"]?-/, raw)).toEqual([]);
  });
});

type Rgb = [number, number, number];

// A tiny resolver for theme.css: hex, var() and color-mix(in srgb, A p%, B).
function themeTokens(theme: 'day' | 'night'): Record<string, string> {
  const css = readFileSync(join(SRC, 'styles/theme.css'), 'utf8').replace(/\/\*[\s\S]*?\*\//g, '');
  const block = (sel: RegExp) => {
    const m = css.match(sel);
    if (!m) throw new Error(`theme.css block ${sel} missing`);
    return Object.fromEntries([...m[1].matchAll(/(--[\w-]+)\s*:\s*([^;]+);/g)].map((d) => [d[1], d[2].trim()]));
  };
  const prim = block(/^:root\s*\{([^}]*)\}/m);
  const day = block(/:root,\s*\[data-theme='light'\]\s*\{([^}]*)\}/);
  const night = block(/\n\[data-theme='dark'\]\s*\{([^}]*)\}/);
  return { ...prim, ...day, ...(theme === 'night' ? night : {}) };
}

function resolve(value: string, t: Record<string, string>): Rgb {
  const v = value.trim();
  const hex = v.match(/^#([0-9a-f]{6})$/i);
  if (hex) return [0, 2, 4].map((i) => parseInt(hex[1].slice(i, i + 2), 16)) as Rgb;
  const ref = v.match(/^var\((--[\w-]+)\)$/);
  if (ref) return resolve(t[ref[1]], t);
  const mix = v.match(/^color-mix\(in srgb,\s*(.+)\)$/);
  if (mix) {
    const [a, b] = topLevel(mix[1], /,/).map((s) => s.trim());
    const [ca, pa] = a.match(/^(.*?)\s+([\d.]+)%$/)!.slice(1);
    const x = resolve(ca, t);
    const y = resolve(b, t);
    const p = parseFloat(pa) / 100;
    return x.map((c, i) => Math.round(c * p + y[i] * (1 - p))) as Rgb;
  }
  throw new Error(`cannot resolve ${value}`);
}

const lum = ([r, g, b]: Rgb) => {
  const f = (c: number) => ((c /= 255) <= 0.03928 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4);
  return 0.2126 * f(r) + 0.7152 * f(g) + 0.0722 * f(b);
};
const ratio = (a: Rgb, b: Rgb) => {
  const [hi, lo] = [lum(a), lum(b)].sort((x, y) => y - x);
  return (hi + 0.05) / (lo + 0.05);
};

describe('contrast', () => {
  const PAGES = ['paper', 'paper-deep', 'paper-white'];
  const INKS = ['ink', 'ink-soft', 'teal-ink', 'tomato-ink', 'mustard-ink', 'denim-ink'];
  // [text role, surface role] pairs that the kit and the pages use.
  const pairs: [string, string][] = [
    ...INKS.flatMap((t) => PAGES.map((s): [string, string] => [t, s])),
    ...['ink', 'ink-soft'].flatMap((t) =>
      ['teal-wash', 'tomato-wash', 'mustard-wash', 'kraft-wash', 'denim-wash'].map((s): [string, string] => [t, s]),
    ),
    ['teal-ink', 'teal-wash'], ['tomato-ink', 'tomato-wash'], ['mustard-ink', 'mustard-wash'], ['denim-ink', 'denim-wash'],
    ['on-bright', 'teal'], ['on-bright', 'mustard'], ['on-bright', 'kraft'], ['on-denim', 'denim'],
    ['on-teal-ink', 'teal-ink'], ['on-tomato-ink', 'tomato-ink'],
    ['chalk', 'board'], ['chalk-dim', 'board'], ['chalk-accent', 'board'],
  ];

  for (const theme of ['day', 'night'] as const) {
    it(`meets 4.5:1 for every text pair in the ${theme} theme`, () => {
      const t = themeTokens(theme);
      const low = pairs
        .map(([fg, bg]) => ({ fg, bg, r: ratio(resolve(`var(--${fg})`, t), resolve(`var(--${bg})`, t)) }))
        .filter((p) => p.r < 4.5)
        .map((p) => `${p.fg} on ${p.bg}: ${p.r.toFixed(2)}`);
      expect(low).toEqual([]);
    });
  }
});

describe('fonts', () => {
  it('requests no Google Fonts file', () => {
    const all = [...files(SRC, ['.css', '.astro', '.ts', '.tsx']), join(ROOT, 'astro.config.mjs')];
    const bad = all.filter((f) => /fonts\.googleapis|fonts\.gstatic/.test(readFileSync(f, 'utf8'))).map((f) => relative(ROOT, f));
    expect(bad).toEqual([]);
  });

  it('serves every @font-face file from /fonts', () => {
    const css = readFileSync(join(SRC, 'styles/global.css'), 'utf8');
    const urls = [...css.matchAll(/url\('([^']+)'\)/g)].map((m) => m[1]);
    expect(urls.length).toBeGreaterThanOrEqual(7);
    for (const u of urls) {
      expect(u.startsWith('/fonts/'), u).toBe(true);
      expect(statSync(join(ROOT, 'public', u)).isFile()).toBe(true);
    }
  });
});

describe('tokens', () => {
  it('defines every var(--x) that is read', () => {
    const code = files(SRC, ['.css', '.astro', '.tsx', '.ts']);
    const defined = new Set<string>();
    const reads: [string, string][] = [];
    for (const f of code) {
      const text = readFileSync(f, 'utf8');
      for (const m of text.matchAll(/(?<![\w-])(--[a-zA-Z][\w-]*)\s*:/g)) defined.add(m[1]);
      for (const m of text.matchAll(/var\((--[a-zA-Z][\w-]*)/g)) {
        if (!m[1].endsWith('-')) reads.push([relative(SRC, f), m[1]]);
      }
    }
    const undefinedReads = reads.filter(([, n]) => !defined.has(n)).map(([f, n]) => `${f}: ${n}`);
    expect([...new Set(undefinedReads)]).toEqual([]);
  });
});
