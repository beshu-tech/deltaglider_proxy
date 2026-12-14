// HIG capitalization of src/next labels (gnome-hig-web writing-visual.md, "Capitalization"), by component type.
import { readdirSync, readFileSync } from 'node:fs';
import { join } from 'node:path';
import { expect, test } from 'vitest';

const NEXT = join(__dirname, '..', 'next');
const SMALL = new Set(['a', 'an', 'the', 'and', 'but', 'or', 'nor', 'for', 'to', 'of', 'in', 'on', 'at', 'by', 'as', 'via', 'per']);
const PROPER = new Set(['DeltaGlider', 'Settings', 'Objects', 'Help', 'Ctrl', 'Home', 'End', 'Enter', 'Backspace', 'Esc', 'Undo']);
type Case = 'header' | 'sentence';
/** Component → prop → case. The skill's table, per kind of control. */
const RULES: Record<string, Record<string, Case>> = {
  // Header: view and dialog titles, buttons, menu items, switch labels, text-field labels, tooltips.
  Dialog: { title: 'header', actionLabel: 'header' },
  ActionDialog: { title: 'header' },
  Placeholder: { title: 'header' },
  BoxedGroup: { title: 'header' },
  ActionRow: { label: 'header' },
  ButtonRow: { title: 'header' },
  LinkRow: { title: 'header' },
  IconButton: { label: 'header' },
  MenuButton: { label: 'header', text: 'header' },
  SwitchRow: { title: 'header' },
  EntryRow: { label: 'header' },
  TextAreaRow: { label: 'header' },
  // A read-only field reads as its editable twin; an expander row is one of them that opens.
  PropertyRow: { label: 'header' },
  ExpanderRow: { title: 'header' },
  // The name of a radio group repeats its group heading.
  RadioRows: { label: 'header' },
  // Sentence: checkbox and radio labels, dropdown labels and items.
  SelectRow: { title: 'sentence' },
  CheckRow: { title: 'sentence' },
  Checkbox: { 'aria-label': 'sentence' },
};

/** Words of a label that may be checked: no code, no numbers, no placeholders. */
function parts(text: string): string[] {
  return text
    .split(/\s+/)
    .map((w) => w.replace(/^[(“"'‘]+|[)”"'’…:,.?!]+$/g, ''))
    .filter((w) => /^[A-Za-z][A-Za-z-]*$/.test(w));
}
const acronym = (w: string) => /^[A-Z0-9]{2,}s?$/.test(w);

export function headerCaseError(text: string): string | null {
  const words = parts(text);
  for (const [i, w] of words.entries()) {
    const edge = i === 0 || i === words.length - 1;
    for (const p of w.split('-')) {
      if (p === '' || /^[A-Z]/.test(p) || acronym(p)) continue;
      if (!edge && SMALL.has(p) && !w.includes('-')) continue;
      return `"${text}": "${p}" needs a capital (header case)`;
    }
  }
  return null;
}

export function sentenceCaseError(text: string): string | null {
  const words = parts(text);
  for (const [i, w] of words.entries()) {
    for (const p of w.split('-').slice(i === 0 ? 1 : 0)) {
      if (!/^[A-Z]/.test(p) || p === 'X' || acronym(p) || PROPER.has(p) || /[A-Z]/.test(p.slice(1))) continue;
      return `"${text}": "${p}" takes no capital (sentence case)`;
    }
  }
  return null;
}

/** The end of a JSX opening tag that starts at `from`: braces, strings and arrows inside are skipped. */
function tagEnd(src: string, from: number): number {
  let depth = 0;
  let quote = '';
  for (let i = from; i < src.length; i++) {
    const c = src[i];
    if (quote) {
      if (c === quote && src[i - 1] !== '\\') quote = '';
    } else if (c === '"' || c === "'" || c === '`') quote = c;
    else if (c === '{') depth++;
    else if (c === '}') depth--;
    else if (c === '>' && depth === 0) return i;
  }
  return src.length;
}

/** The tag with what is inside its braces blanked, but `{'text'}`: the props of nested elements are not its own. */
function topLevel(tag: string): string {
  let depth = 0;
  let out = '';
  for (let i = 0; i < tag.length; i++) {
    const c = tag[i];
    if (c === '{') depth++;
    const literal = depth === 1 && /^\{(['"])[^'"]*\1\}/.test(tag.slice(tag.lastIndexOf('{', i)));
    out += depth === 0 || c === '{' || c === '}' || literal ? c : ' ';
    if (c === '}') depth--;
  }
  return out;
}

/** The texts an expression can give: its string literals; a `${…}` in a template reads as the word X. */
function literals(expr: string): string[] {
  if (/<[A-Za-z]/.test(expr)) return [];
  const out: string[] = [];
  for (const m of expr.matchAll(/'((?:[^'\\]|\\.)*)'|"((?:[^"\\]|\\.)*)"|`([^`]*)`/g)) {
    // A literal in a comparison is a value, not a text.
    if (/(?:[=!]==?|case)$/.test(expr.slice(0, m.index).trimEnd())) continue;
    const text = m[1] ?? m[2] ?? m[3].replace(/\$\{[^}]*\}/g, 'X');
    if (/[A-Za-z]{2}/.test(text)) out.push(text);
  }
  return out;
}

/** The texts of the named props of every `<Component` in the source: plain strings and literals in `{…}`. */
function propStrings(src: string, component: string, props: string[]): string[] {
  const out: string[] = [];
  for (const m of src.matchAll(new RegExp(`<${component}\\b`, 'g'))) {
    const raw = src.slice(m.index, tagEnd(src, m.index));
    const tag = topLevel(raw);
    for (const p of props)
      for (const v of tag.matchAll(new RegExp(`(?:^|[^\\w-])${p}=(?:"([^"]*)"|\\{)`, 'g'))) {
        if (v[1] !== undefined) {
          out.push(v[1]);
          continue;
        }
        const open = v.index + v[0].length - 1;
        out.push(...literals(raw.slice(open + 1, tag.indexOf('}', open))));
      }
  }
  return out;
}

/** The text of `<Button …>Text</Button>` (plain text only). */
function buttonTexts(src: string): string[] {
  const out: string[] = [];
  for (const m of src.matchAll(/<Button\b/g)) {
    const end = tagEnd(src, m.index);
    const text = /^>\s*([^<{]+?)\s*<\/Button>/.exec(src.slice(end));
    if (text) out.push(text[1]);
  }
  return out;
}

/** `label: '…'` of object literals: a menu entry or a column (header), or a radio, check or dropdown option (sentence). */
function objectLabels(src: string): Array<{ text: string; kind: 'header' | 'sentence' }> {
  const out: Array<{ text: string; kind: 'header' | 'sentence' }> = [];
  for (const m of src.matchAll(/\blabel: '([^']+)'/g)) {
    const open = src.lastIndexOf('{', m.index);
    const close = src.indexOf('}', m.index);
    const obj = src.slice(open, close);
    if (/\b(onAction|href|render):/.test(obj)) out.push({ text: m[1], kind: 'header' });
    else if (/\bvalue:/.test(obj)) out.push({ text: m[1], kind: 'sentence' });
  }
  return out;
}

/** `what: '…'` of a keyboard shortcut: the label of its row (header). */
function shortcutLabels(src: string): string[] {
  return [...src.matchAll(/\bwhat: '([^']+)'/g)].map((m) => m[1]);
}

function offences(src: string): string[] {
  const errors: Array<string | null> = [];
  errors.push(...shortcutLabels(src).map(headerCaseError));
  for (const [c, props] of Object.entries(RULES))
    for (const [p, kind] of Object.entries(props)) errors.push(...propStrings(src, c, [p]).map(kind === 'header' ? headerCaseError : sentenceCaseError));
  errors.push(...buttonTexts(src).map(headerCaseError));
  errors.push(...objectLabels(src).map((l) => (l.kind === 'header' ? headerCaseError(l.text) : sentenceCaseError(l.text))));
  return errors.filter((e): e is string => e !== null);
}

test('the case rules', () => {
  expect(headerCaseError('Add to Group…')).toBeNull();
  expect(headerCaseError('Copy 7-Day Link')).toBeNull();
  expect(headerCaseError('Path-style URLs')).not.toBeNull();
  expect(headerCaseError('Keyboard shortcuts')).not.toBeNull();
  expect(headerCaseError('Path-Style URLs')).toBeNull();
  expect(headerCaseError('Access Key ID')).toBeNull();
  expect(sentenceCaseError('Own rules')).toBeNull();
  expect(sentenceCaseError('Generate Keys')).not.toBeNull();
});

test('the guard reads row labels, buttons, menu entries and options', () => {
  expect(offences('<SwitchRow title="Default backend" isSelected />')).toHaveLength(1);
  expect(offences('<EntryRow label="Access key ID" value={v} />')).toHaveLength(1);
  expect(offences('<PropertyRow label="Content type" value={v} />')).toHaveLength(1);
  expect(offences('<SelectRow title="Own Rules" value={v} />')).toHaveLength(1);
  expect(offences('<Checkbox aria-label="Select All" />')).toHaveLength(1);
  expect(offences('<SwitchRow title="Default Backend" isSelected />')).toEqual([]);
  expect(offences("<EntryRow label={i === 0 ? 'Bucket and prefix' : `Bucket and Prefix ${i + 1}`} />")).toHaveLength(1);
  expect(offences('<BoxedGroup title={`Keys for ${user}`}>')).toEqual([]);
  expect(offences("<ActionDialog title={action === 'copy' ? 'Copy To' : 'Move To'}>")).toEqual([]);
  expect(offences('<Button onPress={() => go()}>Show all</Button>')).toHaveLength(1);
  expect(offences("{ id: 'x', label: 'Copy path', onAction: () => 1 }")).toHaveLength(1);
  expect(offences("{ value: 'a', label: 'Generate Keys' }")).toHaveLength(1);
  expect(offences("{ keys: ['/'], what: 'Filter this folder' }")).toHaveLength(1);
});

test('the guard reaches the labels of the real screens', () => {
  const read = (f: string) => readFileSync(join(NEXT, f), 'utf8');
  expect(propStrings(read('UsersPage.tsx'), 'ActionRow', ['label'])).toContain('Rotate Secret Key…');
  expect(propStrings(read('DetailsPane.tsx'), 'PropertyRow', ['label'])).toContain('Content Type');
  expect(buttonTexts(read('ObjectsPage.tsx'))).toContain('Copy To…');
  expect(objectLabels(read('ObjectsPage.tsx'))).toContainEqual({ text: 'Copy Path', kind: 'header' });
  expect(objectLabels(read('UserDialogs.tsx'))).toContainEqual({ text: 'Generate keys', kind: 'sentence' });
});

test('src/next: every label has the capitalization of its kind', () => {
  const off = readdirSync(NEXT)
    .filter((f) => /\.tsx?$/.test(f))
    .flatMap((f) => offences(readFileSync(join(NEXT, f), 'utf8')).map((o) => `${f}: ${o}`));
  expect(off).toEqual([]);
});
