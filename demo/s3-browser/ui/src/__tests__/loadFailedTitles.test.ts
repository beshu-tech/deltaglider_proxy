/** R19-16: a load-error title has no article before a plural noun ("The Jobs Cannot Be Loaded"). */
import { readdirSync, readFileSync } from 'node:fs';
import { join } from 'node:path';
import { expect, test } from 'vitest';

test('every "The <noun> Cannot Be Loaded" title names a singular noun', () => {
  const dir = join(__dirname, '..', 'next');
  const titles: string[] = [];
  for (const f of readdirSync(dir).filter((n) => /\.tsx?$/.test(n))) {
    for (const m of readFileSync(join(dir, f), 'utf8').matchAll(/["'`]The ([A-Z][A-Za-z ]*) Cannot Be Loaded["'`]/g)) titles.push(m[1]);
  }
  expect(titles.length).toBeGreaterThanOrEqual(5);
  expect(titles.filter((t) => /s$/.test(t) && !/(ss|us|is)$/.test(t))).toEqual([]);
});
