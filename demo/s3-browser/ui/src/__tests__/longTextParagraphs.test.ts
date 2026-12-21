/** R8-18: a help text of more than 60 words is several short paragraphs, never one block. */
import { expect, test } from 'vitest';

test('every long text of a next view module has a paragraph break', () => {
  const mods = import.meta.glob('../next/*.ts', { eager: true }) as Record<string, Record<string, unknown>>;
  const blocks: string[] = [];
  for (const [file, mod] of Object.entries(mods)) {
    for (const [name, value] of Object.entries(mod)) {
      if (typeof value !== 'string') continue;
      for (const p of value.split('\n\n')) if (p.split(/\s+/).length > 60) blocks.push(`${file}:${name}`);
    }
  }
  expect(blocks).toEqual([]);
});

// A note of a dialog is a <Note>: it keeps the names in it whole. A raw paragraph skips that rule.
test('no next view writes a raw dialog note', async () => {
  const fs = await import('node:fs');
  const path = await import('node:path');
  const dir = path.resolve(__dirname, '../next');
  const raw = fs
    .readdirSync(dir)
    .filter((f) => f.endsWith('.tsx') && f !== 'DialogParts.tsx')
    .filter((f) => /<p(?![^>]*data-wizard-focus)[^>]*className="next-dialog-note/.test(fs.readFileSync(path.join(dir, f), 'utf8')));
  expect(raw).toEqual([]);
});
