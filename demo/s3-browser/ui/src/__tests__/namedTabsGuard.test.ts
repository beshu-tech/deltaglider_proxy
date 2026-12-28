// R44-3: every AntD <Tabs> goes through NamedTabs, so no tab list is left without a name.
import { readFile, readdir } from 'node:fs/promises';
import { join } from 'node:path';
import { expect, test } from 'vitest';

async function sources(dir: string): Promise<string[]> {
  const out: string[] = [];
  for (const e of await readdir(dir, { withFileTypes: true })) {
    if (e.name === '__tests__') continue;
    const p = join(dir, e.name);
    if (e.isDirectory()) out.push(...(await sources(p)));
    else if (/\.tsx$/.test(e.name)) out.push(p);
  }
  return out;
}

test('no screen imports the AntD Tabs: its tab list would have no name', async () => {
  const root = new URL('../', import.meta.url).pathname;
  const hits: string[] = [];
  for (const f of await sources(root)) {
    const rel = f.replace(root, '');
    const text = await readFile(f, 'utf8');
    if (rel !== 'components/NamedTabs.tsx' && /import\s*\{[^}]*\bTabs\b[^}]*\}\s*from\s*'antd'/.test(text)) hits.push(rel);
  }
  expect(hits).toEqual([]);
});
