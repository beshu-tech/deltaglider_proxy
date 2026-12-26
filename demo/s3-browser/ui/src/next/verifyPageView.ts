// Pure logic of Settings › Replication › Verify the Copies (src/next/VerifyPage.tsx).
// The rules of the classic Verify tab stay in components/jobs/verifyView.ts and jobsView.ts; this file words them for the new page.
import type { ParityFinding, ParityOutcome, ParityStatus, UnresolvedKey } from '../adminApi';
import { actionableParts, distinctErrors, headlineFor, legacyBody, unreadCause, verdictTone, verifierLabel, type VerdictTone } from '../components/jobs/verifyView';
import { conflictPolicyLabel, fixActionMeta, parityKindMeta, rerunVerdictMeta } from '../jobsView';
import { NO_VALUE } from '../kit/logic';
import type { StatusTone } from '../kit/Status';
import { noun, relativeTime } from '../utils';
import { fieldSentence } from './usersView';

/** The page view that a URL names: `?verify=<rule>`; null when there is none. Pure. */
export function verifyInQuery(search: string): string | null {
  const q = new URLSearchParams(search.startsWith('?') ? search.slice(1) : search);
  return q.get('verify') || null;
}

/** What the page shows, in the order the classic tab decides it: the first state that holds. */
export type VerifyState = 'loading' | 'running' | 'cancelled' | 'failed' | 'idle' | 'result';

export function verifyState(i: { loading: boolean; running: boolean; status: ParityStatus['status'] | undefined; hasOutcome: boolean }): VerifyState {
  if (i.loading) return 'loading';
  if (i.running && !i.hasOutcome) return 'running';
  if (i.status === 'cancelled' && !i.hasOutcome) return 'cancelled';
  if (i.status === 'failed' && !i.hasOutcome) return 'failed';
  return i.hasOutcome ? 'result' : 'idle';
}

const TONE: Record<VerdictTone, StatusTone> = { green: 'ok', amber: 'warn', red: 'bad', blue: 'neutral' };

/** The verdict as a status: its headline, tone and the sentence under it (the server's own words win). */
export function verdictOf(o: ParityOutcome): { headline: string; tone: StatusTone; body: string } {
  return { headline: headlineFor(o), tone: TONE[verdictTone(o)], body: fieldSentence(o.verdict_summary || legacyBody(o)) };
}

/** "Conflict policy: newer wins · Mirror delete: on" — it sets up why the verdicts read as they do. */
export function ruleContextText(o: ParityOutcome): string {
  return `Conflict policy: ${conflictPolicyLabel(o.conflict_policy)} · Mirror delete: ${o.replicate_deletes ? 'on' : 'off'}`;
}

/** The counts of the differences, one row each; none when the mirror is in sync. */
export function differenceRows(o: ParityOutcome): Array<{ label: string; value: string; tone: StatusTone }> {
  if (o.in_sync) return [];
  const rows: Array<{ label: string; value: string; tone: StatusTone }> = [];
  if (o.missing_on_dest > 0) rows.push({ label: parityKindMeta('missing_on_dest').label, value: o.missing_on_dest.toLocaleString(), tone: 'warn' });
  if (o.orphan_on_dest > 0) rows.push({ label: parityKindMeta('orphan_on_dest').label, value: o.orphan_on_dest.toLocaleString(), tone: 'neutral' });
  if (o.checksum_mismatch > 0) rows.push({ label: parityKindMeta('checksum_mismatch').label, value: o.checksum_mismatch.toLocaleString(), tone: 'bad' });
  if (o.unverifiable > 0) rows.push({ label: 'Matched on size only', value: o.unverifiable.toLocaleString(), tone: 'neutral' });
  return rows;
}

/** The sample-scoped tally under the counts, or null when nothing is actionable. */
export function actionableText(o: ParityOutcome): string | null {
  const parts = actionableParts(o.actionable);
  return parts.length === 0 ? null : `${parts.join(' · ')} (in the sampled findings, not the exact totals)`;
}

/** The lines under the verdict: when it was checked, and how the two sides were compared. */
export function provenanceLines(o: ParityOutcome, now: number): string[] {
  const lines = [`Checked ${relativeTime(o.scanned_at * 1000, { now })}`];
  if (o.rechecked_at) lines.push(`Objects that could not be read were re-checked ${relativeTime(o.rechecked_at * 1000, { now })}`);
  lines.push(o.regime === 'pure_mirror' ? 'Compared sizes and checksums from the object listing, with no downloads' : 'Compared recorded checksums and sizes, with no downloads');
  return lines;
}

/** The live count line of a running audit: objects done and the rate; empty before the first count. */
export function runningLine(progressText: string, rate: string): string {
  return progressText ? `${progressText} · ${rate}` : '';
}

/** Why the last audit after a result did not finish: it was cancelled, or it failed with the server's error. */
export function lastAttemptText(s: Pick<ParityStatus, 'status' | 'error'> | undefined, resultAt: number, now: number): string | null {
  if (s?.status !== 'cancelled' && s?.status !== 'failed') return null;
  const when = `The result below is from the last audit that finished, ${relativeTime(resultAt * 1000, { now })}`;
  return s.status === 'cancelled' ? `The last audit was cancelled before it finished. ${when}` : `The last audit failed${s.error ? `: ${fieldSentence(s.error)}` : ''}. ${when}`;
}

/** The note of a partial result: the CAUSE decides the remedy; null when the whole mirror was checked. */
export function partialNote(o: ParityOutcome): { title: string; text: string } | null {
  if (!o.truncated) return null;
  const unresolved = o.unresolved ?? 0;
  if (o.cap_hit) {
    const n = o.source_objects + o.dest_objects;
    return {
      title: 'Only Part of the Mirror Was Checked',
      text: `The audit stopped after the first ${n.toLocaleString()} ${noun(n, 'object')}. The rest is unverified, not proven complete, and the counts and findings cover only the scanned part. Raise the cap with the environment variable DGP_PARITY_MAX_OBJECTS to scan more`,
    };
  }
  if (unresolved > 0) return { title: `${unresolved.toLocaleString()} ${noun(unresolved, 'Object')} Could Not Be Read`, text: unreadText(o) };
  return {
    title: 'Only Part of the Mirror Was Checked',
    text: 'The audit covered only part of the mirror, and the rest is unverified. Audit again. If it keeps happening, check the scan cap (DGP_PARITY_MAX_OBJECTS) and the health of the backends',
  };
}

/** The remedy for objects that the backend failed to read: re-check only those; after a failed re-check, the fix that fits the error. */
export function unreadText(o: Pick<ParityOutcome, 'unresolved' | 'unresolved_keys' | 'rechecked_at'>): string {
  const unresolved = o.unresolved ?? 0;
  const keys = o.unresolved_keys ?? [];
  const n = keys.length;
  const lead = `The whole mirror was listed, but the backend kept failing the reads of ${unresolved.toLocaleString()} ${noun(unresolved, 'object')}. ${unresolved === 1 ? 'This object is' : 'These objects are'} unverified.`;
  let next: string;
  if (n === 0) next = 'The audit did not keep their names, so only a full audit can read them again.';
  else {
    next = `A re-check reads only ${n === 1 ? 'this object' : 'these objects'} again, so it is much faster than a full audit.`;
    if (n < unresolved) next += ` The audit kept the names of ${n.toLocaleString()} of them, so the re-check reads those ${n.toLocaleString()}. A full audit reads the other ${(unresolved - n).toLocaleString()}.`;
  }
  if (!o.rechecked_at) return `${lead} ${next}`;
  const them = unresolved === 1 ? 'this object' : 'these objects';
  const cause = unreadCause(keys);
  const fix =
    cause === 'throttled'
      ? 'The backend throttled the reads. Lower the environment variable DGP_PARITY_HEAD_CONCURRENCY to send fewer requests to it at the same time, then re-check again.'
      : cause === 'timeout'
        ? 'The backend did not answer in time. Sending fewer requests does not fix that: check the health of the backend, then re-check again.'
        : 'Read the errors below to find the cause, then re-check again.';
  return `${lead} ${next} A re-check also failed to read ${them}. ${fix}`;
}

/** The unread objects: the errors of their last reads, the names shown, and the button of the re-check. */
export function unreadList(keys: UnresolvedKey[] | undefined, shown = 10): { errors: string[]; names: string[]; more: number; recheck: string | null } {
  const all = keys ?? [];
  return {
    errors: distinctErrors(all),
    names: all.slice(0, shown).map((k) => k.dest_key),
    more: Math.max(0, all.length - shown),
    recheck: all.length === 0 ? null : all.length === 1 ? 'Re-Check This Object' : `Re-Check These ${all.length.toLocaleString()} Objects`,
  };
}

/** The info note when nothing is missing, extra or different, and some objects matched on size only; else null. */
export function sizeOnlyNote(o: ParityOutcome): { title: string; text: string } | null {
  if (o.in_sync || o.unverifiable === 0 || o.missing_on_dest > 0 || o.orphan_on_dest > 0 || o.checksum_mismatch > 0) return null;
  return {
    title: `${o.unverifiable.toLocaleString()} ${noun(o.unverifiable, 'Object Matches', 'Objects Match')} on Size, Not on Checksum`,
    text: 'Their sizes match on both sides, but there was no comparable checksum to prove that the bytes are identical. This is usually because they were written to the backend directly, not through the proxy, or because the two sides store them differently. It is not a mismatch. Write them again through the proxy for full checksum parity',
  };
}

/** One finding as the page shows it. */
export interface FindingRow {
  id: string;
  key: string;
  issue: { label: string; tone: StatusTone };
  /** The verdict of "does a run fix it", and its cause. */
  why: string;
  /** What to do; `runnable` is true for the one action the page runs itself. */
  fix: { label: string; how: string; runnable: boolean };
}

const ISSUE_TONE: Record<string, StatusTone> = { missing_on_dest: 'warn', orphan_on_dest: 'neutral', checksum_mismatch: 'bad' };

export function findingRow(f: ParityFinding): FindingRow {
  const issue = { label: parityKindMeta(f.kind).label, tone: ISSUE_TONE[f.kind] ?? 'neutral' };
  const rem = f.remediation;
  if (!rem) {
    const vl = verifierLabel(f.verifier);
    return { id: `${f.kind}:${f.key}`, key: f.key, issue, why: `${fieldSentence(f.detail)}${vl ? ` · ${vl}` : ''}`, fix: { label: NO_VALUE, how: '', runnable: false } };
  }
  const v = rerunVerdictMeta(rem.rerun_helps);
  const fix = fixActionMeta(rem.fix, rem.fix_detail);
  return {
    id: `${f.kind}:${f.key}`,
    key: f.key,
    issue,
    why: [v.label, v.cause ?? fieldSentence(rem.reason_detail)].filter(Boolean).join(' · '),
    fix: fix.runnable ? { label: 'Run the rule', how: fieldSentence(rem.fix_detail), runnable: true } : { label: fix.label, how: fieldSentence(fix.how ?? rem.fix_detail), runnable: false },
  };
}

/** The findings of every kind in one list (each kind is capped at 100 by the server). */
export function findingRows(o: ParityOutcome): FindingRow[] {
  return [...o.missing_samples, ...o.orphan_samples, ...o.mismatch_samples].map(findingRow);
}

/** The line over the findings: how many shown of how many differences, and how many a run of the rule fixes. */
export function findingsCaption(o: ParityOutcome, rows: FindingRow[]): string {
  const total = o.missing_on_dest + o.orphan_on_dest + o.checksum_mismatch;
  const shown = rows.length;
  const parts = [shown < total ? `Showing the first ${shown.toLocaleString()} of ${total.toLocaleString()} differences` : null];
  const fixed = rows.filter((r) => r.fix.runnable).length;
  if (fixed > 0) parts.push(`A run of the rule fixes ${fixed.toLocaleString()} of the ${shown.toLocaleString()} shown`);
  parts.push('After a fix, audit again to confirm');
  return parts.filter(Boolean).join('. ');
}

/** True when a run of the rule fixes at least one shown finding: the page offers Run Now. */
export function offersRunNow(rows: FindingRow[]): boolean {
  return rows.some((r) => r.fix.runnable);
}
