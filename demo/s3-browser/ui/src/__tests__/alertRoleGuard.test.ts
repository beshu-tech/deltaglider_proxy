// R22-4/R22-6: role="alert" is read out at once, so it stays for a real error. A new place with one needs a decision here.
import { readdirSync, readFileSync, statSync } from 'node:fs';
import { join, relative } from 'node:path';
import { expect, test } from 'vitest';

const SRC = join(__dirname, '..');
const ALERT = /role=(?:"alert"|\{[^}]*'alert'[^}]*\})|role: 'alert'/g;

/** The places with an alert role, and how many each has: a field error, a failed request, a refusal, an urgent banner. */
const ERRORS: Record<string, number> = {
  'ChunkErrorBoundary.tsx': 1,
  'components/AdmissionBlockEditorModal.tsx': 2,
  'components/BucketCard.tsx': 3,
  'components/BucketKeySetup.tsx': 4,
  'components/CloneNameModal.tsx': 1,
  'components/CreateBucketModal.tsx': 3,
  'components/DeltaEfficiencyPanel.tsx': 1,
  'components/DestinationPickerModal.tsx': 1,
  'components/FormField.tsx': 2,
  'components/ProxyDownNotice.tsx': 1,
  'components/RuleFilterFields.tsx': 1,
  'components/SetupWizard.tsx': 3,
  'components/ShareChoice.tsx': 1,
  'components/Sidebar.tsx': 1,
  'components/StatePlaceholders.tsx': 1,
  'components/StorageBanner.tsx': 1,
  'components/UploadPage.tsx': 3,
  'components/UploadProgressList.tsx': 1,
  'components/advancedPanels.tsx': 1,
  'components/dashboard/DashboardToolbar.tsx': 1,
  'kit/Dialog.tsx': 1,
  'kit/Shell.tsx': 1,
  'kit/Toast.tsx': 1,
  'next/CompressionPage.tsx': 2,
  'next/DashboardPage.tsx': 1,
  'next/DialogParts.tsx': 1,
  'next/EncryptionDialogs.tsx': 1,
  'next/JobStartDialogs.tsx': 2,
  'next/LogsPage.tsx': 1,
  'next/ObjectsPage.tsx': 1,
  'next/SetupPage.tsx': 3,
  'next/SystemYamlDialogs.tsx': 2,
};

function sources(dir: string): string[] {
  return readdirSync(dir).flatMap((name) => {
    const path = join(dir, name);
    if (statSync(path).isDirectory()) return name === '__tests__' ? [] : sources(path);
    return /\.(ts|tsx)$/.test(name) ? [path] : [];
  });
}

test('an alert role stays in the places that show an error', () => {
  const found: Record<string, number> = {};
  for (const path of sources(SRC)) {
    const rel = relative(SRC, path);
    if (rel === 'noticeRole.ts') continue;
    const n = readFileSync(path, 'utf8').match(ALERT)?.length ?? 0;
    if (n > 0) found[rel] = n;
  }
  expect(found).toEqual(ERRORS);
});

test('the guard sees an alert role', () => {
  expect('<p role="alert">'.match(ALERT)).toHaveLength(1);
  expect("<div role={x ? 'alert' : undefined}>".match(ALERT)).toHaveLength(1);
  expect('<p role="status">'.match(ALERT)).toBeNull();
});
