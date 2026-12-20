// A placeholder never clips on a phone: a text input cannot wrap it, so a literal stays short (about 330 px of row at 390 px).
import { readdirSync, readFileSync } from 'node:fs';
import { join } from 'node:path';
import { expect, test } from 'vitest';

const DIR = join(__dirname, '..', 'next');
/** Characters that fit one row at 390 px: Inter 14 px is about 7.4 px a character, the mono face about 8.4. */
const FITS = { plain: 40, mono: 36 };

test('every literal placeholder of the new interface fits one line at 390 px', () => {
  const tooLong: string[] = [];
  for (const file of readdirSync(DIR).filter((f) => f.endsWith('.tsx'))) {
    const src = readFileSync(join(DIR, file), 'utf8');
    for (const el of src.matchAll(/<(?:EntryRow|TextSettingRow)\b[\s\S]*?\/>/g)) {
      const text = /placeholder="([^"]+)"/.exec(el[0])?.[1];
      if (text === undefined) continue;
      const limit = /\smono\b/.test(el[0]) ? FITS.mono : FITS.plain;
      if (text.length > limit) tooLong.push(`${file}: "${text}" (${text.length} > ${limit})`);
    }
  }
  expect(tooLong).toEqual([]);
});
