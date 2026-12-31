// R2-03: a classic dialog with fields is a GuardedModal; the AntD Modal stays for dialogs that hold no typed input.
import { readFile, readdir } from 'node:fs/promises';
import { join } from 'node:path';
import { expect, test } from 'vitest';

const NO_TYPED_INPUT = [
  'components/GuardedModal.tsx',
  'components/CredentialsModal.tsx',
  'components/jobs/LifecycleRunConfirm.tsx',
  'components/ApplyDialog.tsx',
  'components/CommandPalette.tsx',
  'components/ShortcutsHelp.tsx',
  'components/FilePreview.tsx',
  'components/InspectorPanel.tsx',
  'components/CopySectionYamlButton.tsx',
  'components/ReloginModal.tsx',
  'components/RuleFilterFields.tsx',
  'components/UploadPage.tsx',
  'components/StorageConfirmHost.tsx',
  'components/HeldRowsNote.tsx',
];

async function sources(dir: string): Promise<string[]> {
  const out: string[] = [];
  for (const e of await readdir(dir, { withFileTypes: true })) {
    if (e.name === '__tests__' || e.name === 'next' || e.name === 'kit') continue;
    const p = join(dir, e.name);
    if (e.isDirectory()) out.push(...(await sources(p)));
    else if (/\.tsx$/.test(e.name)) out.push(p);
  }
  return out;
}

test('every AntD <Modal> outside the list is a GuardedModal', async () => {
  const root = new URL('../', import.meta.url).pathname;
  const hits: string[] = [];
  for (const f of await sources(root)) {
    const rel = f.replace(root, '');
    if (/<Modal[\s>]/.test(await readFile(f, 'utf8')) && !NO_TYPED_INPUT.includes(rel)) hits.push(rel);
  }
  expect(hits).toEqual([]);
});
