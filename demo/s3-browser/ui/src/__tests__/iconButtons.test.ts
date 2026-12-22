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
