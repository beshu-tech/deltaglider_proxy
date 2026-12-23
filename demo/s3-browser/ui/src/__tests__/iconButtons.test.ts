// R15-14: an icon-only button shows its name as a tooltip: classic uses IconButton, next uses the kit IconButton.
import { readdirSync, readFileSync } from 'node:fs';
import { join } from 'node:path';
import ts from 'typescript';
import { expect, test } from 'vitest';

const SRC = join(__dirname, '..');
const files = readdirSync(SRC, { recursive: true, encoding: 'utf8' })
  .filter((f) => /\.tsx$/.test(f) && !f.includes('__tests__'))
  .map((f) => ({ file: f, text: readFileSync(join(SRC, f), 'utf8') }));

function bareIconButtons(file: string, text: string): string[] {
  const sf = ts.createSourceFile(file, text, ts.ScriptTarget.Latest, true, ts.ScriptKind.TSX);
  const hits: string[] = [];
  const visit = (n: ts.Node) => {
    if (ts.isJsxSelfClosingElement(n) && n.tagName.getText() === 'Button') {
      const hasIcon = n.attributes.properties.some((p) => ts.isJsxAttribute(p) && p.name.getText() === 'icon');
      if (hasIcon) hits.push(`${file}:${sf.getLineAndCharacterOfPosition(n.getStart()).line + 1}`);
    }
    ts.forEachChild(n, visit);
  };
  visit(sf);
  return hits;
}

test('no classic antd Button holds only an icon', () => {
  const hits = files
    .filter((s) => !s.file.startsWith('next/') && !s.file.startsWith('kit/'))
    .flatMap((s) => bareIconButtons(s.file, s.text));
  expect(hits).toEqual([]);
});

test('the next interface builds icon buttons only through the kit', () => {
  const bare = files.filter((s) => s.file.startsWith('next/') && /<RacButton|kit-btn--icon["' ]/.test(s.text)).map((s) => s.file);
  expect(bare).toEqual([]);
});

function switchesWithAriaLabel(file: string, text: string): string[] {
  const sf = ts.createSourceFile(file, text, ts.ScriptTarget.Latest, true, ts.ScriptKind.TSX);
  const hits: string[] = [];
  const visit = (n: ts.Node) => {
    if (ts.isJsxSelfClosingElement(n) && n.tagName.getText() === 'Switch' && n.attributes.properties.some((p) => ts.isJsxAttribute(p) && p.name.getText() === 'aria-label')) {
      hits.push(`${file}:${sf.getLineAndCharacterOfPosition(n.getStart()).line + 1}`);
    }
    ts.forEachChild(n, visit);
  };
  visit(sf);
  return hits;
}

test('a classic switch with no text names itself through LabelledSwitch, so its tooltip is its name', () => {
  const hits = files
    .filter((s) => !s.file.startsWith('next/') && !s.file.startsWith('kit/') && s.file !== 'components/LabelledSwitch.tsx')
    .flatMap((s) => switchesWithAriaLabel(s.file, s.text));
  expect(hits).toEqual([]);
});

// R16-7: a link or a native button that names itself with aria-label (an icon-only one) also shows that name as a tooltip, in both interfaces.
function namedLinksWithoutTitle(file: string, text: string): string[] {
  const sf = ts.createSourceFile(file, text, ts.ScriptTarget.Latest, true, ts.ScriptKind.TSX);
  const hits: string[] = [];
  const attr = (n: ts.JsxOpeningLikeElement, name: string) => n.attributes.properties.some((p) => ts.isJsxAttribute(p) && p.name.getText() === name);
  const visit = (n: ts.Node) => {
    const el = ts.isJsxOpeningElement(n) ? n.parent : undefined;
    const hasText = !!el && el.children.some((c) => ts.isJsxText(c) && /\w/.test(c.text));
    if ((ts.isJsxSelfClosingElement(n) || ts.isJsxOpeningElement(n)) && ['a', 'Link', 'button'].includes(n.tagName.getText()) && attr(n, 'aria-label') && !attr(n, 'title') && !hasText) {
      hits.push(`${file}:${sf.getLineAndCharacterOfPosition(n.getStart()).line + 1}`);
    }
    ts.forEachChild(n, visit);
  };
  visit(sf);
  return hits;
}

test('a link or a native button that names itself with aria-label has a title', () => {
  expect(files.flatMap((s) => namedLinksWithoutTitle(s.file, s.text))).toEqual([]);
  expect(namedLinksWithoutTitle('x.tsx', '<a href="/" aria-label="Home"><Icon /></a>')).toHaveLength(1);
  expect(namedLinksWithoutTitle('x.tsx', '<a href="/" aria-label="Home" title="Home" />')).toHaveLength(0);
  expect(namedLinksWithoutTitle('x.tsx', '<a href="/" aria-label="Sign in with X"><Icon />Sign in with X</a>')).toHaveLength(0);
  expect(namedLinksWithoutTitle('x.tsx', '<button type="button" aria-label="Scan"><ReloadOutlined /></button>')).toHaveLength(1);
});
