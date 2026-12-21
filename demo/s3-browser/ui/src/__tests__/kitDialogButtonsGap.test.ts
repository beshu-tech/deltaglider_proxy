// R9-13: the focus ring of the first button (a destructive dialog focuses Cancel) must not touch the text above it.
import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { expect, test } from 'vitest';

const KIT = readFileSync(join(__dirname, '..', 'kit', 'kit.css'), 'utf8');

test('the buttons of a kit Dialog sit below the content with a gap larger than the form gap', () => {
  const buttons = /(?:^|\n)\.kit-dialog__buttons \{([^}]*)\}/.exec(KIT)?.[1] ?? '';
  const form = /(?:^|\n)\.kit-dialog__form \{([^}]*)\}/.exec(KIT)?.[1] ?? '';
  const gap = Number(/gap:\s*(\d+)px/.exec(form)?.[1]);
  const extra = Number(/margin-block-start:\s*(\d+)px/.exec(buttons)?.[1] ?? 0);
  expect(extra, 'the buttons row adds space above it').toBeGreaterThanOrEqual(8);
  expect(gap + extra).toBeGreaterThanOrEqual(24);
});
