/** R57-3: text after a status ("✓ Completed · 2 processed") sits on the status word's baseline; the icon is top-aligned and would set it. */
import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { expect, test } from 'vitest';

test('the word of a status takes the container baseline', () => {
  const css = readFileSync(join(__dirname, '../kit/kit.css'), 'utf8');
  const rule = /\.kit-status\s*>\s*span\s*\{([^}]*)\}/.exec(css);
  expect(rule?.[1]).toMatch(/align-self:\s*baseline/);
});
