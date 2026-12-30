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

test('R56-1 every dialog that saves a row answers its failure through useDialogError; only dialogFailure.ts catches a removed row', () => {
  const files = readdirSync(NEXT).filter((f) => /\.tsx?$/.test(f));
  const text = (f: string) => readFileSync(join(NEXT, f), 'utf8');
  for (const f of ['UserDialogs.tsx', 'RuleDialogs.tsx', 'AdmissionDialogs.tsx', 'DeliveryDialogs.tsx', 'BackendDialogs.tsx', 'GroupDialogs.tsx', 'ExternalAuthDialogs.tsx']) expect(text(f)).toContain('useDialogError(');
  // A dialog that shows the sentence of a failed save itself keeps a removed row open.
  const own = files.filter((f) => /isSessionExpired\(e\) \? onSessionExpired\(\) : setError\(/.test(text(f)));
  expect(own).toEqual([]);
  const catching = files.filter((f) => f !== 'dialogFailure.ts' && /instanceof RowRemoved/.test(text(f)));
  expect(catching).toEqual([]);
});
