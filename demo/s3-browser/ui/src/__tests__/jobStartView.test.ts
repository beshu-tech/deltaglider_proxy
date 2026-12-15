// The bucket lists and words of Heal Metadata and Re-Encrypt of several buckets; a text that states server behaviour names its fact.
import { expect, test } from 'vitest';
import { healRows, keepFailed, reencryptRows, searchRows } from '../jobPick';
import { actionLabel, emptyListText, HEAL_REFERENCE_NOTE, HEAL_REFRESH_NOTE, HEAL_WHILE, refusalLine, skippedText, startedText } from '../next/jobStartView';
import { bucketKeyEff, eff } from '../test/encryption';
import { citeProblems, fact } from '../test/serverFacts';

const FACTS = {
  gate: fact('a heal job holds its bucket like a re-encrypt and a migrate, so writes to it wait', ['jobs/mod.rs', 'matches!(self, Self::Reencrypt | Self::Migrate | Self::Backfill)'], ['maintenance/gate.rs', '"backfill-metadata" => "a metadata backfill",']),
  refresh: fact('a heal keeps the served Last-Modified unless refresh_last_modified is sent', ['maintenance/backfill.rs', 'pub refresh_last_modified: bool,']),
  refKey: fact('a heal converts a delta that names its reference only as dg-ref-key', ['maintenance/backfill.rs', 'dg-ref-key conversion failed: {e}']),
};

test('the facts of the texts hold', () => {
  expect(citeProblems(FACTS)).toEqual([]);
});

test(`the heal texts say what the job does (${FACTS.gate.says}; ${FACTS.refresh.says}; ${FACTS.refKey.says})`, () => {
  expect(HEAL_WHILE).toContain('temporary 503');
  expect(HEAL_REFRESH_NOTE).toContain('Last-Modified');
  expect(HEAL_REFERENCE_NOTE).toContain('dg-ref-key');
});

const origins = [
  { name: 'releases', backend_name: ' hetzner-fsn1 ', effective_encryption: bucketKeyEff() },
  { name: 'db-archive', backend_name: null, effective_encryption: eff({ reencrypt: true, legacy_key_id: 'old-key', backend: 'aws-dr' }) },
  { name: 'downloads', effective_encryption: eff({ reencrypt: false }) },
  { name: 'broken', backend_name: 'gone', effective_encryption: null },
];

test('the heal list holds every bucket, with the resolved backend or "default"', () => {
  expect(healRows(origins).map((r) => [r.bucket, r.backend])).toEqual([['releases', 'hetzner-fsn1'], ['db-archive', 'default'], ['downloads', 'default'], ['broken', 'gone']]);
});

test('the re-encrypt list holds only buckets the server says a job can change, and counts the rest', () => {
  const { rows, skipped } = reencryptRows(origins);
  expect(rows.map((r) => r.bucket)).toEqual(['releases', 'db-archive']);
  expect(skipped).toBe(2);
  expect(rows[1]).toMatchObject({ backend: 'aws-dr' });
  expect(rows[1].encryption).toMatch(/, legacy key old-key$/);
});

test('the search matches bucket or backend in any case; an empty search keeps all', () => {
  const rows = healRows(origins);
  expect(searchRows(rows, 'HETZ').map((r) => r.bucket)).toEqual(['releases']);
  expect(searchRows(rows, ' db-').map((r) => r.bucket)).toEqual(['db-archive']);
  expect(searchRows(rows, '  ')).toHaveLength(4);
});

test('after a start only the buckets that failed stay selected', () => {
  expect(keepFailed(['a', 'b', 'c'], [{ bucket: 'b' }])).toEqual(['b']);
  expect(keepFailed(['a'], [])).toEqual([]);
});

test('the words: counts, empty lists, refusals and the toast', () => {
  expect(actionLabel('heal', 0)).toBe('Heal Metadata');
  expect(actionLabel('reencrypt', 1)).toBe('Re-Encrypt (1 Bucket)');
  expect(actionLabel('reencrypt', 3)).toBe('Re-Encrypt (3 Buckets)');
  expect(emptyListText(0, 'heal')).toBe('No buckets');
  expect(emptyListText(0, 'reencrypt')).toBe('No bucket has objects that the job can change');
  expect(emptyListText(2, 'heal')).toBe('No bucket matches the search');
  expect(skippedText(0)).toBeNull();
  expect(skippedText(1)).toBe('1 bucket is not listed: the job has nothing to change there (plaintext with no older key, or a native mode)');
  expect(skippedText(2)).toMatch(/^2 buckets are not listed: .* in them /);
  expect(refusalLine({ bucket: 'b', error: 'a job already runs.' })).toBe('b: a job already runs');
  expect(startedText('heal', ['a', 'b'])).toBe('Metadata heal started for a, b');
  expect(startedText('reencrypt', ['a'])).toBe('Re-encryption started for a');
});
