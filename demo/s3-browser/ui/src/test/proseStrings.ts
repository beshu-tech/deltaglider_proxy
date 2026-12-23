/** The user-visible prose strings of the UI sources, found on the TypeScript syntax tree. Test helper. */
import { readdirSync, readFileSync } from 'node:fs';
import { join } from 'node:path';
import ts from 'typescript';

const SRC = join(__dirname, '..');

export interface Prose {
  file: string;
  line: number;
  text: string;
}

const SKIP_DIRS = /(^|\/)(__tests__|test|schemas)\//;
const SKIP_FILES = /(\.test\.tsx?|\.d\.ts|storyboard\.tsx|docsBundle\.ts|docSearchIndex\.ts|clientSnippets\.ts)$/;

/** A string is prose when it has a space between two words, or a short form or a word that STE replaces (a placeholder "e.g. ci-bot"); code, class names and paths have none. */
const isProse = (s: string) => (/[A-Za-z]{2,}\s+[A-Za-z]{2,}/.test(s) || /\be\.g\.|\bi\.e\.|\bvia\b/.test(s)) && !/^(?:https?:|\/|\.|#|[a-z-]+:)/.test(s.trim()) && !s.includes('\n  ');

export function proseStrings(): Prose[] {
  const out: Prose[] = [];
  const files = readdirSync(SRC, { recursive: true, encoding: 'utf8' }).filter(
    (f) => /\.tsx?$/.test(f) && !SKIP_DIRS.test(f) && !SKIP_FILES.test(f),
  );
  for (const file of files) {
    const text = readFileSync(join(SRC, file), 'utf8');
    const sf = ts.createSourceFile(file, text, ts.ScriptTarget.Latest, true, file.endsWith('x') ? ts.ScriptKind.TSX : ts.ScriptKind.TS);
    const add = (node: ts.Node, value: string) => {
      const squashed = value.replace(/\s+/g, ' ').trim();
      if (isProse(squashed)) out.push({ file, line: sf.getLineAndCharacterOfPosition(node.getStart()).line + 1, text: squashed });
    };
    const visit = (node: ts.Node) => {
      if (ts.isImportDeclaration(node) || ts.isExportDeclaration(node) || ts.isTypeNode(node) || ts.isLiteralTypeNode(node)) return;
      // A property name, an element access and a comparison are code: only a value is text.
      if (ts.isStringLiteral(node) || ts.isNoSubstitutionTemplateLiteral(node)) {
        const p = node.parent;
        const code =
          (ts.isPropertyAssignment(p) && p.name === node) ||
          ts.isElementAccessExpression(p) ||
          ts.isBinaryExpression(p) && [ts.SyntaxKind.EqualsEqualsEqualsToken, ts.SyntaxKind.ExclamationEqualsEqualsToken].includes(p.operatorToken.kind) ||
          ts.isCaseClause(p);
        if (!code) add(node, node.text);
      } else if (ts.isTemplateExpression(node)) {
        add(node, [node.head.text, ...node.templateSpans.map((s) => `\u0001${s.literal.text}`)].join(''));
      } else if (ts.isJsxText(node)) {
        add(node, node.text);
      }
      ts.forEachChild(node, visit);
    };
    visit(sf);
  }
  return out;
}
