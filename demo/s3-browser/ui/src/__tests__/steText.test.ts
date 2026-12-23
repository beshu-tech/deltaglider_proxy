// R15-12: the user text of both interfaces is ASD-STE100 (simple tenses, no contractions, no Latin short forms).
import { expect, test } from 'vitest';
import { proseStrings } from '../test/proseStrings';

const prose = proseStrings();

const RULES: Record<string, RegExp> = {
  contraction: /\b\w+n['’]t\b|\b(?:it|that|there|here|you|we|they|what|who|let|how)['’]s\b|\b\w+['’](?:re|ll|ve|d|m)\b/i,
  'latin short form': /\be\.g\.|\bi\.e\.|\betc\.?(?=\W|$)/i,
  via: /\bvia\b/i,
  // Present perfect. `have/has` + an adjective (unsaved, failed) or a noun is not a tense.
  'perfect tense': /\b(?:has|have|had)\s+(?:been|(?!unsaved\b|failed\b|updated\b|expired\b|limited\b|required\b|supposed\b)[a-z]+ed)\b/i,
  'word that STE replaces': /\b(?:utili[sz]e[sd]?|approximately|prior to|initiate[sd]?|due to|in order to)\b/i,
};

test.each(Object.entries(RULES))('no user string has a %s', (_name, rx) => {
  const hits = prose.filter((p) => rx.test(p.text)).map((p) => `${p.file}:${p.line}: ${p.text.slice(0, 120)}`);
  expect(hits).toEqual([]);
});

/** A long dash joins two sentences in one: write two. The classic files below still hold some (a ratchet: this list only shrinks). */
const LEGACY_DASH = new Set<string>([
  'components/ActionChips.tsx',
  'components/AdminPage.tsx',
  'components/AnalyticsSection.tsx',
  'components/BackendEncryptionEditor.tsx',
  'components/BucketCard.tsx',
  'components/CredentialsModePanel.tsx',
  'components/DeltaEfficiencyPanel.tsx',
  'components/FullIamYamlModal.tsx',
  'components/HeroSavingsPanel.tsx',
  'components/InspectorPanel.tsx',
  'components/MaskedSecretInput.tsx',
  'components/MetricsPage.tsx',
  'components/PermissionEditor.tsx',
  'components/ReplicationRuleFields.tsx',
  'components/ScanStatusBanner.tsx',
  'components/ShortcutsHelp.tsx',
  'components/SlackConnectorCard.tsx',
  'components/advancedPanels.tsx',
  'components/jobs/RulesPanel.tsx',
  'components/jobs/VerifyTab.tsx',
  // A page title is `Page — DeltaGlider Proxy`: the dash is the separator, not a sentence.
  'pageTitle.ts',
]);
const DASH = /\s[—–]\s|\s[—–]$|^[—–]\s/;

/** Runtime sentences: the text of a toast, a message or an error, and the next interface as a whole. */
const NEXT_FILES = /^(next|kit)\//;

test('no sentence of the next interface has a long dash', () => {
  const hits = prose.filter((p) => NEXT_FILES.test(p.file) && DASH.test(p.text)).map((p) => `${p.file}:${p.line}: ${p.text.slice(0, 120)}`);
  expect(hits).toEqual([]);
});

test('every listed classic file still holds a long dash: a clean file leaves the list', () => {
  const dashed = new Set(prose.filter((p) => DASH.test(p.text)).map((p) => p.file));
  expect([...LEGACY_DASH].filter((f) => f !== 'pageTitle.ts' && !dashed.has(f))).toEqual([]);
});

test('the classic files that still hold a long dash are the listed ones', () => {
  const files = [...new Set(prose.filter((p) => !NEXT_FILES.test(p.file) && DASH.test(p.text)).map((p) => p.file))].sort();
  expect(files.filter((f) => !LEGACY_DASH.has(f))).toEqual([]);
});
