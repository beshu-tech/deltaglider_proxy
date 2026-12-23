import { readdirSync, readFileSync } from 'node:fs';
import { join } from 'node:path';
import { expect, test } from 'vitest';

const DIR = join(__dirname, '..', 'queries');

// A request about an existing item reads the list again when it fails too (a 404: the item is gone, its row must go).
test('a query mutation that acts on an existing item invalidates on settle, not only on success', () => {
  const off: string[] = [];
  for (const file of readdirSync(DIR).filter((f) => f.endsWith('.ts'))) {
    const blocks = readFileSync(join(DIR, file), 'utf8').split(/^export function /m).slice(1);
    for (const b of blocks) {
      const name = /^(\w+)/.exec(b)?.[1] ?? '';
      if (/onSuccess:\s*invalidate\b/.test(b) && !/^useCreate/.test(name)) off.push(`${file}: ${name}`);
    }
  }
  expect(off).toEqual([]);
});
