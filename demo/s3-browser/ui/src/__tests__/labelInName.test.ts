// R18-9 (WCAG 2.5.3): a button with a visible text and an aria-label has a name that starts with that text.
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

test('every Button with a visible text has an aria-label that starts with it', () => {
  const bad: string[] = [];
  for (const file of sources(join(__dirname, '..'))) {
    const sf = ts.createSourceFile(file, readFileSync(file, 'utf8'), ts.ScriptTarget.Latest, true, ts.ScriptKind.TSX);
    const visit = (n: ts.Node) => {
      if (ts.isJsxElement(n) && n.openingElement.tagName.getText() === 'Button') {
        const attr = n.openingElement.attributes.properties.find((a): a is ts.JsxAttribute => ts.isJsxAttribute(a) && a.name.getText() === 'aria-label');
        const text = decode(n.children.filter(ts.isJsxText).map((t) => t.text).join(' '));
        const start = attr ? labelStart(attr.initializer) : null;
        // A glyph only (no letter, no digit) is not a text to speak.
        if (start !== null && /[\p{L}\p{N}]/u.test(text) && !start.toLowerCase().startsWith(text.toLowerCase())) {
          bad.push(`${file.slice(join(__dirname, '..').length + 1)}:${sf.getLineAndCharacterOfPosition(n.getStart()).line + 1} "${text}" vs "${start}"`);
        }
      }
      ts.forEachChild(n, visit);
    };
    visit(sf);
  }
  expect(bad).toEqual([]);
});
