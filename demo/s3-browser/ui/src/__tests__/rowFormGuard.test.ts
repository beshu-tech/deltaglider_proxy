// S50: a row dialog holds its form only through `useRowForm`, so after a refusal the form shows what the next save writes.
import { readdirSync, readFileSync, statSync } from 'node:fs';
import { join, relative } from 'node:path';
import { expect, test } from 'vitest';

const root = join(__dirname, '..');
function sources(dir: string): string[] {
  return readdirSync(dir).flatMap((n) => {
    const p = join(dir, n);
    if (statSync(p).isDirectory()) return n === '__tests__' || n === 'test' ? [] : sources(p);
    return /\.tsx?$/.test(n) && !/\.test\.tsx?$/.test(n) ? [p] : [];
  });
}
const files = sources(root).map((f) => ({ path: relative(root, f), text: readFileSync(f, 'utf8') }));
const CHOKE = ['next/settingWrite.ts', 'next/rowTicks.ts'];

/** Each exported function of a file: its signature (to the body) and its body (to the next exported function). */
function components(text: string): Array<{ name: string; signature: string; body: string }> {
  const starts = [...text.matchAll(/^export function (\w+)/gm)];
  return starts.map((m, i) => {
    const whole = text.slice(m.index, starts[i + 1]?.index ?? text.length);
    const open = whole.search(/\)(?::[^{]*)?\s*\{\s*$/m);
    return { name: m[1], signature: whole.slice(0, open), body: whole.slice(open) };
  });
}

/** The names of the props types of a file that hold an `edit: EditBase` (a dialog may name its props by type). */
const propsTypes = (text: string) => [...text.matchAll(/(?:interface|type) (\w+)(?:<[^>]*>)?\s*(?:=\s*)?\{[^}]*\bedit\??:\s*EditBase</g)].map((m) => m[1]);

test('every dialog that edits a row (an EditBase prop) takes its form from useRowForm', () => {
  const dialogs = files
    .filter((f) => !CHOKE.includes(f.path))
    .flatMap((f) => {
      const typed = propsTypes(f.text);
      const edits = (sig: string) => /\bedit\??:\s*EditBase</.test(sig) || typed.some((t) => new RegExp(`\\}:\\s*${t}\\b`).test(sig));
      return components(f.text).filter((c) => edits(c.signature)).map((c) => ({ ...c, path: f.path }));
    });
  expect(dialogs.length).toBeGreaterThanOrEqual(9);
  expect(dialogs.filter((d) => !/\buseRowForm\(edit\b/.test(d.body)).map((d) => `${d.path}: ${d.name}`)).toEqual([]);
});

test('the base you saw and the row a rebase shows are read only by the choke point', () => {
  const hits = files.filter((f) => !CHOKE.includes(f.path) && /\b(?:edit|ed|editing\.edit|renaming\.edit|held)\??\.(?:from|shown|mixed)\b/.test(f.text)).map((f) => f.path);
  expect(hits).toEqual([]);
});

test('the merge, the rebase and the dialog ticks have one home each', () => {
  const imports = /import \{[^}]*\b(?:mergeEdit|rebaseOnto|judgeEdit)\b[^}]*\} from '[^']*settingWrite'/;
  expect(files.filter((f) => !CHOKE.includes(f.path) && imports.test(f.text)).map((f) => f.path)).toEqual([]);
  expect(files.filter((f) => /\buseEditTicks\b/.test(f.text)).map((f) => f.path)).toEqual(['next/rowTicks.ts']);
  expect(files.find((f) => f.path === 'next/rowTicks.ts')!.text).not.toMatch(/export function useEditTicks/);
});
