// R45-2: every radio group and table of the classic interface has an accessible name.
import { readFile, readdir } from 'node:fs/promises';
import { join } from 'node:path';
import { expect, test } from 'vitest';

async function sources(dir: string): Promise<string[]> {
  const out: string[] = [];
  for (const e of await readdir(dir, { withFileTypes: true })) {
    if (e.name === '__tests__' || e.name === 'test') continue;
    const p = join(dir, e.name);
    if (e.isDirectory()) out.push(...(await sources(p)));
    else if (/\.tsx$/.test(e.name)) out.push(p);
  }
  return out;
}

/** The text of every opening tag that starts with `open` (braces and quotes balanced up to the closing `>`). */
function openingTags(text: string, open: string): string[] {
  const out: string[] = [];
  for (let i = text.indexOf(open); i >= 0; i = text.indexOf(open, i + 1)) {
    let depth = 0;
    let j = i + open.length;
    for (; j < text.length; j++) {
      const c = text[j];
      if (c === '{') depth++;
      else if (c === '}') depth--;
      else if (c === '>' && depth === 0 && text[j - 1] !== '=') break;
    }
    out.push(text.slice(i, j + 1));
  }
  return out;
}

const NAMED = /aria-label(ledby)?=/;

test('every Radio.Group has an aria-label or aria-labelledby', async () => {
  const root = new URL('../', import.meta.url).pathname;
  const hits: string[] = [];
  for (const f of await sources(root)) {
    const text = await readFile(f, 'utf8');
    for (const tag of openingTags(text.replace(/^\s*(\*|\/\/).*$/gm, ''), '<Radio.Group')) if (!NAMED.test(tag)) hits.push(`${f.replace(root, '')}: ${tag.slice(0, 60).replace(/\s+/g, ' ')}`);
  }
  expect(hits).toEqual([]);
});

test('no screen imports the AntD Table: its table would have no name (NamedTable names it)', async () => {
  const root = new URL('../', import.meta.url).pathname;
  const hits: string[] = [];
  for (const f of await sources(root)) {
    const rel = f.replace(root, '');
    const text = await readFile(f, 'utf8');
    // ObjectTable is a named grid of its own.
    if (rel !== 'components/NamedTable.tsx' && rel !== 'components/ObjectTable.tsx' && /import\s*\{[^}]*\bTable\b[^}]*\}\s*from\s*'antd'/.test(text)) hits.push(rel);
  }
  expect(hits).toEqual([]);
});

test('every role="table" element has an aria-label', async () => {
  const root = new URL('../', import.meta.url).pathname;
  const hits: string[] = [];
  for (const f of await sources(root)) {
    const text = await readFile(f, 'utf8');
    for (const m of text.matchAll(/<div\b[^>]*role="table"[^>]*>/g)) if (!/aria-label(ledby)?=/.test(text.slice(Math.max(0, m.index - 200), m.index + m[0].length + 200))) hits.push(f.replace(root, ''));
  }
  expect(hits).toEqual([]);
});

// R46-3: a textarea has no visible text of its own; a placeholder is not a name.
test('every textarea has an aria-label, an aria-labelledby or an id that a label points at', async () => {
  const root = new URL('../', import.meta.url).pathname;
  const hits: string[] = [];
  for (const f of await sources(root)) {
    const text = (await readFile(f, 'utf8')).replace(/^\s*(\*|\/\/).*$/gm, '');
    for (const open of ['<Input.TextArea', '<textarea', '<GlobListTextArea'])
      for (const tag of openingTags(text, open)) if (!NAMED.test(tag) && !/\bid=/.test(tag)) hits.push(`${f.replace(root, '')}: ${tag.slice(0, 60).replace(/\s+/g, ' ')}`);
  }
  expect(hits).toEqual([]);
});
