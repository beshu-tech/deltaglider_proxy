// The words and rules of Verify the Copies (src/next/verifyPageView.ts); each text that states server behaviour names its fact.
import { describe, expect, test } from 'vitest';
import type { ParityFinding, ParityOutcome } from '../adminApi';
import { parityKindMeta } from '../jobsView';
import { citeProblems, fact } from '../test/serverFacts';
import {
  actionableText,
  differenceRows,
  findingRow,
  findingRows,
  findingsCaption,
  lastAttemptText,
  offersRunNow,
  partialNote,
  provenanceLines,
  ruleContextText,
  sizeOnlyNote,
  unreadList,
  unreadText,
  verdictOf,
  verifyInQuery,
  verifyState,
} from '../next/verifyPageView';

const FACTS = {
  midSync: fact('an audit is refused (409) while a run of the rule is in progress', ['api/admin/replication.rs', 'a replication run is in progress for this rule — verify after it settles']),
  oneAudit: fact('a second audit of one rule is refused (409) while one is active', ['api/admin/replication.rs', 'a verify of this rule is already active — cancel it or wait for its end']),
  recheck: fact('a re-check needs the kept names of the unread objects, and 409s without them', ['replication/verify.rs', 'the last audit did not keep the list of unread objects — run a full audit']),
  names: fact('the audit keeps at most 1000 names of unread objects', ['replication/parity.rs', 'pub const UNRESOLVED_KEYS_CAP: usize = 1000;']),
  samples: fact('each kind of difference keeps at most 100 samples', ['replication/parity.rs', 'pub const SAMPLE_CAP: usize = 100;']),
  cap: fact('the listing stops at DGP_PARITY_MAX_OBJECTS (default one million objects)', ['replication/parity.rs', 'pub const MAX_PARITY_OBJECTS: usize = 1_000_000;']),
  head: fact('DGP_PARITY_HEAD_CONCURRENCY sets the reads at one time', ['config/tuning.rs', 'env "DGP_PARITY_HEAD_CONCURRENCY"']),
} as const;

test('the facts of the texts hold', () => {
  expect(citeProblems(FACTS)).toEqual([]);
});

const outcome = (over: Partial<ParityOutcome> = {}): ParityOutcome => ({
  rule_name: 'r', source_bucket: 'releases', dest_bucket: 'db-archive', source_objects: 100, dest_objects: 100, matched: 100,
  missing_on_dest: 0, orphan_on_dest: 0, checksum_mismatch: 0, unverifiable: 0, truncated: false, in_sync: true, scanned_at: 1_000,
  conflict_policy: 'newer-wins', replicate_deletes: false, actionable: { rerun_fixes: 0, rerun_conditional: 0, needs_manual: 0, copy_failing: 0 },
  missing_samples: [], orphan_samples: [], mismatch_samples: [], ...over,
});

describe('the view in the URL', () => {
  test('?verify names the rule; the rule editor query does not', () => {
    expect(verifyInQuery('?verify=copy%20hz')).toBe('copy hz');
    expect(verifyInQuery('verify=a')).toBe('a');
    expect(verifyInQuery('?rule=a')).toBeNull();
    expect(verifyInQuery('?verify=')).toBeNull();
  });
});

describe('the state of the page, in the order of the classic tab', () => {
  const base = { loading: false, running: false, status: 'completed' as const, hasOutcome: false };
  test.each([
    [{ loading: true }, 'loading'],
    [{ running: true }, 'running'],
    [{ running: true, hasOutcome: true }, 'result'],
    [{ status: 'cancelled' as const }, 'cancelled'],
    [{ status: 'failed' as const }, 'failed'],
    [{ status: 'idle' as const }, 'idle'],
    [{ status: 'cancelled' as const, hasOutcome: true }, 'result'],
    [{ status: 'failed' as const, hasOutcome: true }, 'result'],
  ])('%j is %s', (over, state) => {
    expect(verifyState({ ...base, ...over })).toBe(state);
  });
});

describe('the verdict', () => {
  test('the server verdict decides the tone; its sentence is the body without a final period', () => {
    expect(verdictOf(outcome({ verdict: 'safe', verdict_summary: 'All 100 objects match.' }))).toEqual({ headline: 'Verified in sync', tone: 'ok', body: 'All 100 objects match' });
    expect(verdictOf(outcome({ in_sync: false, verdict: 'at_risk', checksum_mismatch: 2 })).tone).toBe('bad');
    expect(verdictOf(outcome({ in_sync: false, verdict: 'at_risk', missing_on_dest: 2 })).tone).toBe('warn');
    expect(verdictOf(outcome({ in_sync: false, verdict: 'incomplete', unverifiable: 1 })).tone).toBe('neutral');
  });

  test('an outcome from before the verdict field gets the count rule and a derived sentence', () => {
    expect(verdictOf(outcome()).body).toBe('All 100 objects match. No missing files, no extras');
    expect(verdictOf(outcome({ in_sync: false, missing_on_dest: 3 }))).toMatchObject({ tone: 'warn', headline: 'Differences found' });
  });

  test('the rule context and the counts', () => {
    expect(ruleContextText(outcome({ conflict_policy: 'skip-if-dest-exists', replicate_deletes: true }))).toBe('Conflict policy: skip if destination exists · Mirror delete: on');
    expect(differenceRows(outcome())).toEqual([]);
    expect(differenceRows(outcome({ in_sync: false, missing_on_dest: 1200, orphan_on_dest: 2, checksum_mismatch: 3, unverifiable: 4 })).map((r) => [r.label, r.value])).toEqual([
      ['Missing on destination', '1,200'],
      ['Extra on destination', '2'],
      ['Checksum mismatch', '3'],
      ['Matched on size only', '4'],
    ]);
  });

  test('R29-5: a count row and the chip of a finding of that kind use the same words', () => {
    const rows = differenceRows(outcome({ in_sync: false, missing_on_dest: 1, orphan_on_dest: 1, checksum_mismatch: 1 })).map((r) => r.label);
    expect(rows).toEqual(['missing_on_dest', 'orphan_on_dest', 'checksum_mismatch'].map((k) => parityKindMeta(k).label));
  });

  test('the tally names only the clauses above zero, and says it covers the samples', () => {
    expect(actionableText(outcome())).toBeNull();
    expect(actionableText(outcome({ actionable: { rerun_fixes: 5, rerun_conditional: 0, needs_manual: 2, copy_failing: 1 } }))).toBe('Re-run will fix 5 · 2 need attention · 1 failing (in the sampled findings, not the exact totals)');
  });

  test('provenance: when it was checked, a re-check, and how the sides were compared', () => {
    const now = 1_000_000 + 7_200_000;
    expect(provenanceLines(outcome({ scanned_at: 1_000, regime: 'pure_mirror' }), now)).toEqual(['Checked 2h ago', 'Compared sizes and checksums from the object listing, with no downloads']);
    expect(provenanceLines(outcome({ scanned_at: 1_000, rechecked_at: 1_000 }), now)[1]).toMatch(/^Objects that could not be read were re-checked/);
  });

  test('an audit after a result that did not finish says why', () => {
    expect(lastAttemptText({ status: 'completed' }, 1_000, 0)).toBeNull();
    expect(lastAttemptText({ status: 'cancelled' }, 1_000, 2_000_000)).toMatch(/^The last audit was cancelled before it finished\. The result below is from the last audit that finished, /);
    expect(lastAttemptText({ status: 'failed', error: 'list failed: refused.' }, 1_000, 2_000_000)).toMatch(/^The last audit failed: list failed: refused\. The result below/);
  });
});

describe('a partial result: the cause decides the remedy', () => {
  test(`the cap names its variable (${FACTS.cap.says})`, () => {
    const n = partialNote(outcome({ in_sync: false, truncated: true, cap_hit: true, source_objects: 600_000, dest_objects: 400_000 }));
    expect(n?.title).toBe('Only Part of the Mirror Was Checked');
    expect(n?.text).toContain('after the first 1,000,000 objects');
    expect(n?.text).toContain('DGP_PARITY_MAX_OBJECTS');
    expect(n?.text).not.toContain('DGP_PARITY_HEAD_CONCURRENCY');
  });

  test('unread objects: re-check them, not the cap', () => {
    const keys = Array.from({ length: 3 }, (_, i) => ({ dest_key: `k${i}`, error: 'source: service error: 503 SlowDown' }));
    const n = partialNote(outcome({ in_sync: false, truncated: true, unresolved: 3, unresolved_keys: keys }));
    expect(n?.title).toBe('3 Objects Could Not Be Read');
    expect(n?.text).toContain('A re-check reads only these objects again');
    expect(n?.text).not.toContain('DGP_PARITY_MAX_OBJECTS');
    expect(unreadText(outcome({ unresolved: 1, unresolved_keys: [keys[0]] }))).toContain('This object is unverified');
  });

  test(`the list is capped, and the text says which names a re-check reads (${FACTS.names.says})`, () => {
    const t = unreadText({ unresolved: 1500, unresolved_keys: Array.from({ length: 1000 }, (_, i) => ({ dest_key: `k${i}` })) });
    expect(t).toContain('The audit kept the names of 1,000 of them, so the re-check reads those 1,000. A full audit reads the other 500.');
  });

  test(`no kept names: only a full audit helps (${FACTS.recheck.says})`, () => {
    expect(unreadText({ unresolved: 4 })).toContain('The audit did not keep their names, so only a full audit can read them again.');
    expect(unreadList(undefined).recheck).toBeNull();
  });

  test(`after a failed re-check the fix follows the error (${FACTS.head.says})`, () => {
    const at = (error: string) => unreadText({ unresolved: 2, unresolved_keys: [{ dest_key: 'a', error }, { dest_key: 'b', error }], rechecked_at: 5 });
    expect(at('destination: 503 SlowDown')).toContain('Lower the environment variable DGP_PARITY_HEAD_CONCURRENCY');
    expect(at('destination: operation timed out')).toContain('did not answer in time');
    expect(at('destination: operation timed out')).not.toContain('DGP_PARITY_HEAD_CONCURRENCY');
    expect(at('something else')).toContain('Read the errors below');
  });

  test('the unread list shows ten names, the rest as a count, and the re-check button names its count', () => {
    const keys = Array.from({ length: 13 }, (_, i) => ({ dest_key: `k${i}`, error: 'e' }));
    expect(unreadList(keys)).toMatchObject({ errors: ['e'], more: 3, recheck: operatorWords(13) });
    expect(unreadList([keys[0]]).recheck).toBe('Re-Check This Object');
  });

  test('a whole result has no note; a cut one with neither cause says to audit again', () => {
    expect(partialNote(outcome())).toBeNull();
    expect(partialNote(outcome({ in_sync: false, truncated: true }))?.text).toContain('Audit again');
  });

  test('only size matched: an info note that is not a mismatch', () => {
    expect(sizeOnlyNote(outcome({ in_sync: false, unverifiable: 1 }))?.title).toBe('1 Object Matches on Size, Not on Checksum');
    expect(sizeOnlyNote(outcome({ in_sync: false, unverifiable: 2, missing_on_dest: 1 }))).toBeNull();
    expect(sizeOnlyNote(outcome())).toBeNull();
  });
});

const operatorWords = (n: number) => `Re-Check These ${n} Objects`;

describe('findings', () => {
  const finding = (over: Partial<ParityFinding> = {}): ParityFinding => ({
    key: 'a/b.zip', kind: 'missing_on_dest', unverifiable: false, detail: 'not on the destination',
    remediation: { reason: 'missing_on_destination', reason_detail: 'The object is missing on the destination.', rerun_helps: { verdict: 'yes' }, fix: { action: 'run_now' }, fix_detail: 'A run copies it.' },
    ...over,
  } as ParityFinding);

  test('a finding a run fixes offers the rule run; the others say what to do by hand', () => {
    const run = findingRow(finding());
    expect(run).toMatchObject({ key: 'a/b.zip', issue: { label: 'Missing on destination', tone: 'warn' }, why: 'Re-run fixes this · The object is missing on the destination', fix: { label: 'Run the rule', runnable: true } });
    const del = findingRow(finding({ kind: 'orphan_on_dest', remediation: { reason: 'missing_on_destination', reason_detail: 'x', rerun_helps: { verdict: 'no', why: 'orphan_needs_delete' }, fix: { action: 'delete_from_dest', foreign: false }, fix_detail: 'd' } } as Partial<ParityFinding>));
    expect(del.fix).toEqual({ label: 'Delete from destination', how: 'Remove it in Browser with a bulk delete', runnable: false });
    expect(del.why).toBe('A re-run does not help · needs a delete');
  });

  test('a finding with no remediation keeps the old detail and the verifier', () => {
    const r = findingRow(finding({ remediation: undefined, verifier: 'size_only', detail: 'size differs.' }));
    expect(r.why).toBe('size differs · size only');
    expect(r.fix.runnable).toBe(false);
  });

  test(`the caption counts shown and total, and what a run fixes (${FACTS.samples.says})`, () => {
    const o = outcome({ in_sync: false, missing_on_dest: 250, missing_samples: Array.from({ length: 100 }, (_, i) => finding({ key: `k${i}` })) });
    const rows = findingRows(o);
    expect(rows).toHaveLength(100);
    expect(offersRunNow(rows)).toBe(true);
    expect(findingsCaption(o, rows)).toBe('Showing the first 100 of 250 differences. A run of the rule fixes 100 of the 100 shown. After a fix, audit again to confirm');
    expect(offersRunNow([])).toBe(false);
  });

  test(`the audit buttons wait for a run (${FACTS.midSync.says}; ${FACTS.oneAudit.says})`, async () => {
    const { auditBlockedReason } = await import('../components/jobs/verifyView');
    expect(auditBlockedReason('running')).toMatch(/run of this rule is in progress/);
    expect(auditBlockedReason('idle')).toBeNull();
  });
});
