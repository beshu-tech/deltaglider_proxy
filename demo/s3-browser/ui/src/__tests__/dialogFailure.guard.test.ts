/** R54-1: a dialog answers a failed write through `useDialogError`, so a gone item closes it: no file makes its own `dialogError`. */
import { readdirSync, readFileSync } from 'node:fs';
import { join } from 'node:path';
import { expect, test } from 'vitest';

const NEXT = join(import.meta.dirname, '..', 'next');

test('only dialogFailure.ts defines a dialog failure helper; the dialogs of groups, sign-in rules, buckets and Migrate use it', () => {
  const files = readdirSync(NEXT).filter((f) => /\.tsx?$/.test(f));
  const own = files.filter((f) => f !== 'dialogFailure.ts' && /function dialogError\(/.test(readFileSync(join(NEXT, f), 'utf8')));
  expect(own).toEqual([]);
  for (const f of ['GroupDialogs.tsx', 'ExternalAuthDialogs.tsx', 'BucketDialogs.tsx', 'MigrateDialog.tsx']) expect(readFileSync(join(NEXT, f), 'utf8')).toContain('useDialogError(');
});
