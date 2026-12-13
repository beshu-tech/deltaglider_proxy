// HIG capitalization of src/next labels: header case for titles, buttons, menu items, column
// headers and group headings; sentence case for row and field labels and dropdown and radio options.
import { readdirSync, readFileSync } from 'node:fs';
import { join } from 'node:path';
import { expect, test } from 'vitest';

const NEXT = join(__dirname, '..', 'next');
const SMALL = new Set(['a', 'an', 'the', 'and', 'but', 'or', 'nor', 'for', 'to', 'of', 'in', 'on', 'at', 'by', 'as', 'via', 'per']);
const PROPER = new Set(['DeltaGlider', 'Settings', 'Objects', 'Help', 'Ctrl', 'Home', 'End', 'Enter', 'Backspace', 'Esc', 'Undo']);
const SENTENCE_PROPS: Record<string, string[]> = {
  EntryRow: ['label'],
  SelectRow: ['title'],
  SwitchRow: ['title'],
  PropertyRow: ['label'],
  ExpanderRow: ['title'],
  RadioRows: ['label'],
};
const HEADER_PROPS: Record<string, string[]> = {
  ActionRow: ['label'],
  ButtonRow: ['title'],
  LinkRow: ['title'],
  BoxedGroup: ['title'],
  Dialog: ['title', 'actionLabel'],
  ActionDialog: ['title'],
  Placeholder: ['title'],
  IconButton: ['label'],
  MenuButton: ['label', 'text'],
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
      if (!/^[A-Z]/.test(p) || acronym(p) || PROPER.has(p) || /[A-Z]/.test(p.slice(1))) continue;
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

/** Plain string values of the named props of every `<Component` in the source. */
function propStrings(src: string, component: string, props: string[]): string[] {
  const out: string[] = [];
  for (const m of src.matchAll(new RegExp(`<${component}\\b`, 'g'))) {
    const tag = topLevel(src.slice(m.index, tagEnd(src, m.index)));
    for (const p of props)
      for (const v of tag.matchAll(new RegExp(`\\b${p}=(?:"([^"]*)"|\\{'([^']*)'\\}|\\{"([^"]*)"\\})`, 'g'))) out.push(v[1] ?? v[2] ?? v[3]);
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

/** `label: '…'` of object literals: a menu entry or a column (header), or an option (sentence). */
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

function offences(src: string): string[] {
  const errors: Array<string | null> = [];
  for (const [c, props] of Object.entries(SENTENCE_PROPS)) errors.push(...propStrings(src, c, props).map(sentenceCaseError));
  for (const [c, props] of Object.entries(HEADER_PROPS)) errors.push(...propStrings(src, c, props).map(headerCaseError));
  errors.push(...buttonTexts(src).map(headerCaseError));
  errors.push(...objectLabels(src).map((l) => (l.kind === 'header' ? headerCaseError(l.text) : sentenceCaseError(l.text))));
  return errors.filter((e): e is string => e !== null);
}

test('the case rules', () => {
  expect(headerCaseError('Add to Group…')).toBeNull();
  expect(headerCaseError('Copy 7-Day Link')).toBeNull();
  expect(headerCaseError('Path-style URLs')).not.toBeNull();
  expect(headerCaseError('Keyboard shortcuts')).not.toBeNull();
  expect(sentenceCaseError('Access key ID')).toBeNull();
  expect(sentenceCaseError('DeltaGlider metadata')).toBeNull();
  expect(sentenceCaseError('Path-Style URLs')).not.toBeNull();
  expect(sentenceCaseError('Default Backend')).not.toBeNull();
});

test('the guard reads row labels, buttons, menu entries and options', () => {
  expect(offences('<SwitchRow title="Default Backend" isSelected />')).toHaveLength(1);
  expect(offences('<ExpanderRow title="DeltaGlider Metadata" value={x}>')).toHaveLength(1);
  expect(offences('<Button onPress={() => go()}>Show all</Button>')).toHaveLength(1);
  expect(offences("{ id: 'x', label: 'Copy path', onAction: () => 1 }")).toHaveLength(1);
  expect(offences("{ value: 'a', label: 'Generate Keys' }")).toHaveLength(1);
});

test('the guard reaches the labels of the real screens', () => {
  const read = (f: string) => readFileSync(join(NEXT, f), 'utf8');
  expect(propStrings(read('UsersPage.tsx'), 'ActionRow', ['label'])).toContain('Rotate Secret Key…');
  expect(propStrings(read('DetailsPane.tsx'), 'PropertyRow', ['label'])).toContain('Content type');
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
