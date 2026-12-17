// R2-12: an AntD Drawer is a dialog; with no title it needs aria-label or aria-labelledby (axe aria-dialog-name).
import { readFile, readdir } from 'node:fs/promises';
import { join } from 'node:path';
import ts from 'typescript';
import { expect, test } from 'vitest';

async function sources(dir: string): Promise<string[]> {
  const out: string[] = [];
  for (const e of await readdir(dir, { withFileTypes: true })) {
    if (e.name === '__tests__' || e.name === 'test') continue;
    const p = join(dir, e.name);
    if (e.isDirectory()) out.push(...(await sources(p)));
    else if (e.name.endsWith('.tsx') && !e.name.endsWith('.test.tsx') && e.name !== 'storyboard.tsx') out.push(p);
  }
  return out;
}

function unnamedDrawers(file: string, text: string): string[] {
  const sf = ts.createSourceFile(file, text, ts.ScriptTarget.Latest, true, ts.ScriptKind.TSX);
  // Only the AntD Drawer: the kit Drawer is a plain panel, not a dialog.
  const fromAntd = sf.statements.some(
    (s) => ts.isImportDeclaration(s) && s.moduleSpecifier.getText(sf).includes("'antd'") && s.importClause?.namedBindings?.getText(sf).split(/[\s,{}]+/).includes('Drawer'),
  );
  if (!fromAntd) return [];
  const hits: string[] = [];
  const visit = (node: ts.Node) => {
    if ((ts.isJsxSelfClosingElement(node) || ts.isJsxOpeningElement(node)) && node.tagName.getText(sf) === 'Drawer') {
      const named = node.attributes.properties.some((p) => {
        if (ts.isJsxSpreadAttribute(p)) return true;
        const name = p.name.getText(sf);
        if (name === 'aria-label' || name === 'aria-labelledby') return true;
        return name === 'title' && p.initializer?.getText(sf) !== '{null}';
      });
      if (!named) hits.push(`${file}:${sf.getLineAndCharacterOfPosition(node.getStart(sf)).line + 1}`);
    }
    ts.forEachChild(node, visit);
  };
  visit(sf);
  return hits;
}

test('every AntD Drawer has a name', async () => {
  const hits: string[] = [];
  for (const f of await sources(join(__dirname, '..'))) hits.push(...unnamedDrawers(f, await readFile(f, 'utf8')));
  expect(hits).toEqual([]);
});

test('the guard sees an unnamed Drawer', () => {
  const src = "import { Drawer } from 'antd';\nexport const A = () => <Drawer title={null} open />;\nexport const B = () => <Drawer aria-label=\"x\" open />;";
  expect(unnamedDrawers('a.tsx', src)).toEqual(['a.tsx:2']);
});
