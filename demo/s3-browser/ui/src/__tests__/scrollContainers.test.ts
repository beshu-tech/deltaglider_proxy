// R15-5: a box that scrolls with only text in it is a ScrollBox (a tab stop with a name while it overflows).
import { readdirSync, readFileSync } from 'node:fs';
import { join } from 'node:path';
import { expect, test } from 'vitest';

const SRC = join(__dirname, '..');
const sources = readdirSync(SRC, { recursive: true, encoding: 'utf8' })
  .filter((f) => /\.tsx$/.test(f) && !f.includes('__tests__') && f !== 'components/ScrollBox.tsx')
  .map((f) => ({ file: f, text: readFileSync(join(SRC, f), 'utf8') }));

const SCROLLS = /overflow(?:X|Y)?:\s*'(?:auto|scroll)'/;

/** These files scroll a pane that holds focusable controls or has its own tab stop: axe accepts both. */
const HOLDS_CONTROLS = new Set([
  'App.tsx', 'components/AdminPage.tsx', 'components/BucketFleetList.tsx', 'components/InspectorPanel.tsx',
  'components/Lightbox.tsx', 'components/LogsPanel.tsx', 'components/MasterDetailPanel.tsx', 'components/ObjectTable.tsx',
  'components/RuleFilterFields.tsx', 'components/SetupWizard.tsx', 'components/Sidebar.tsx', 'components/UploadPage.tsx',
  'components/UserForm.tsx', 'components/GroupsPanel.tsx', 'screens/BrowserScreen.tsx', 'components/AdminSidebar.tsx',
  'components/BackfillMetadataModal.tsx', 'components/CommandPalette.tsx', 'components/DocsPage.tsx',
  'components/ReencryptProposalModal.tsx', 'components/ShortcutsHelp.tsx', 'components/UploadProgressList.tsx',
]);

test('every scrolling box in the classic interface is a ScrollBox or holds controls', () => {
  const bare = sources
    .filter((s) => SCROLLS.test(s.text) && !s.text.includes('<ScrollBox') && !HOLDS_CONTROLS.has(s.file))
    .map((s) => s.file);
  expect(bare).toEqual([]);
});

test('the files that hold controls still scroll (the list stays short)', () => {
  const stale = [...HOLDS_CONTROLS].filter((f) => !SCROLLS.test(sources.find((s) => s.file === f)?.text ?? ''));
  expect(stale).toEqual([]);
});
