// R18-9, R27-4 (WCAG 2.5.3): an element with a visible text and an aria-label has a name that starts with that text.
import { readdirSync, readFileSync, statSync } from 'node:fs';
import { join } from 'node:path';
import ts from 'typescript';
import { expect, test } from 'vitest';

function sources(dir: string): string[] {
  return readdirSync(dir).flatMap((n) => {
    const p = join(dir, n);
    if (statSync(p).isDirectory()) return n === '__tests__' ? [] : sources(p);
    return n.endsWith('.tsx') ? [p] : [];
  });
}

/** The static start of an aria-label: a string, or a template up to its first `${`. Null when it is not static. */
function labelStart(init: ts.JsxAttribute['initializer']): string | null {
  const e = init && ts.isJsxExpression(init) ? init.expression : init;
  if (!e) return null;
  if (ts.isStringLiteral(e) || ts.isNoSubstitutionTemplateLiteral(e)) return e.text;
  return ts.isTemplateExpression(e) ? e.head.text : null;
}

const decode = (t: string) => t.replace(/&amp;/g, '&').replace(/&apos;/g, "'").replace(/\s+/g, ' ').trim();

/** The visible text of an element made of plain text only; null when a child is an element or an expression (the text is not known here). */
function plainText(children: ts.NodeArray<ts.JsxChild>): string | null {
  const parts: string[] = [];
  for (const c of children) {
    if (ts.isJsxText(c)) parts.push(c.text);
    else if (ts.isJsxExpression(c) && c.expression && (ts.isStringLiteral(c.expression) || ts.isNoSubstitutionTemplateLiteral(c.expression))) parts.push(c.expression.text);
    else return null;
  }
  return decode(parts.join(' '));
}

/** The aria-label start that does not begin with the visible text of `n`, or null when it does (or the text is not known). */
function mismatch(n: ts.JsxElement): { text: string; start: string } | null {
  const attr = n.openingElement.attributes.properties.find((a): a is ts.JsxAttribute => ts.isJsxAttribute(a) && a.name.getText() === 'aria-label');
  // A Button holds an icon and a text: only its text children count. Any other element must be plain text.
  const isButton = n.openingElement.tagName.getText() === 'Button';
  const text = isButton ? decode(n.children.filter(ts.isJsxText).map((t) => t.text).join(' ')) : plainText(n.children);
  const start = attr ? labelStart(attr.initializer) : null;
  // A glyph only (no letter, no digit) is not a text to speak.
  if (start === null || text === null || !/[\p{L}\p{N}]/u.test(text) || start.toLowerCase().startsWith(text.toLowerCase())) return null;
  return { text, start };
}

function mismatchesIn(file: string, code: string): string[] {
  const sf = ts.createSourceFile(file, code, ts.ScriptTarget.Latest, true, ts.ScriptKind.TSX);
  const bad: string[] = [];
  const visit = (n: ts.Node) => {
    const m = ts.isJsxElement(n) ? mismatch(n) : null;
    if (m) bad.push(`${file}:${sf.getLineAndCharacterOfPosition(n.getStart()).line + 1} "${m.text}" vs "${m.start}"`);
    ts.forEachChild(n, visit);
  };
  visit(sf);
  return bad;
}

test('every element with a visible text and an aria-label has a name that starts with it', () => {
  const root = join(__dirname, '..');
  const bad = sources(root).flatMap((file) => mismatchesIn(file.slice(root.length + 1), readFileSync(file, 'utf8')));
  expect(bad).toEqual([]);
});

// The rule sees a link, a native button and a Button the same way.
test.each([
  ['a', '<a href="/" aria-label="Return home">Back to Home</a>'],
  ['button', '<button aria-label="Close dialog">Dismiss</button>'],
  ['Button', '<Button aria-label="Close dialog">Dismiss</Button>'],
])('the rule catches a mismatched %s', (_tag, jsx) => {
  expect(mismatchesIn('x.tsx', `const x = ${jsx};`)).toHaveLength(1);
});

test.each([
  ['a', '<a href="/" aria-label="Back to Home page">Back to Home</a>'],
  ['an icon-only button', '<button aria-label="Close dialog">×</button>'],
])('the rule passes %s', (_tag, jsx) => {
  expect(mismatchesIn('x.tsx', `const x = ${jsx};`)).toEqual([]);
});
