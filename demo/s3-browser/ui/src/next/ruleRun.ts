// The Run Now state machine of a replication or lifecycle rule: it says only what the server said. Pure.
// Server: api/admin/{lifecycle,replication}.rs run_now (202; lifecycle names its run id, replication sends 0), jobs.rs job_runs.
import type { JobRunEntry } from '../adminApi';
import { ApiError } from '../errorHandling';
import { isActiveJobStatus } from '../jobsView';
import { endedWord, type RuleKind } from './rulesView';

/** How long the page looks for the run it started before it says that it does not see it. */
export const FIND_WINDOW_MS = 60_000;

export type RunState =
  | { phase: 'sending'; baseline: number; at: number }
  | { phase: 'refused'; text: string }
  | { phase: 'unknown'; baseline: number; at: number }
  | { phase: 'started'; baseline: number; runId: number | null; at: number }
  | { phase: 'running'; runId: number }
  | { phase: 'ended'; run: JobRunEntry }
  | { phase: 'lost'; baseline: number; runId: number | null; at: number };

export type RunEvent =
  /** The POST goes out; `baseline` is the newest run id the page knew before it. */
  | { type: 'send'; baseline: number; now: number }
  /** 202: lifecycle names its run, replication does not (null). */
  | { type: 'accepted'; runId: number | null }
  /** 4xx or 5xx with a reason: nothing started. */
  | { type: 'refused'; reason: string }
  /** No answer (network, timeout): the outcome is not known. */
  | { type: 'no-answer' }
  /** A read of the rule's runs, newest first. */
  | { type: 'runs'; runs: readonly JobRunEntry[]; now: number };

/** The run this request started: its id, else the first manual run after the baseline. */
function ours(runs: readonly JobRunEntry[], baseline: number, runId: number | null): JobRunEntry | undefined {
  if (runId) return runs.find((r) => r.id === runId);
  return [...runs].reverse().find((r) => r.id > baseline && r.triggered_by === 'run-now');
}

export function stepRun(s: RunState | null, e: RunEvent): RunState | null {
  if (e.type === 'send') return { phase: 'sending', baseline: e.baseline, at: e.now };
  if (!s) return s;
  if (e.type === 'accepted') return s.phase === 'sending' ? { phase: 'started', baseline: s.baseline, runId: e.runId, at: s.at } : s;
  if (e.type === 'refused') return s.phase === 'sending' ? { phase: 'refused', text: e.reason } : s;
  if (e.type === 'no-answer') return s.phase === 'sending' ? { phase: 'unknown', baseline: s.baseline, at: s.at } : s;
  // A read of the runs: only a run this request started moves the state.
  if (s.phase === 'refused' || s.phase === 'ended' || s.phase === 'sending') return s;
  const runId = s.phase === 'running' ? s.runId : s.phase === 'started' || s.phase === 'lost' ? s.runId : null;
  const baseline = s.phase === 'running' ? s.runId - 1 : s.baseline;
  const run = ours(e.runs, baseline, runId);
  if (run) return isActiveJobStatus(run.status) ? { phase: 'running', runId: run.id } : { phase: 'ended', run };
  if (s.phase === 'started' && e.now - s.at > FIND_WINDOW_MS) return { phase: 'lost', baseline: s.baseline, runId: s.runId, at: s.at };
  return s;
}

/** The event of a failed POST: a 4xx or a 503 is the server saying no; anything else may have started the run. */
export function failedRunEvent(e: unknown, text: string): RunEvent {
  if (e instanceof ApiError && ((e.status >= 400 && e.status < 500) || e.status === 503)) return { type: 'refused', reason: text };
  return { type: 'no-answer' };
}

/** The run id a 202 names: lifecycle sends one; replication sends 0, which names none. */
export function acceptedRunId(body: unknown): number | null {
  const id = (body as { run_id?: unknown } | null)?.run_id;
  return typeof id === 'number' && id > 0 ? id : null;
}

/** The page reads the runs while a run may come or goes on. */
export function runWatched(s: RunState | null): boolean {
  return s !== null && (s.phase === 'started' || s.phase === 'running');
}

const n = (v: number) => v.toLocaleString('en-US');

/** What a settled run did, from its record: only counts the server stored. */
export function runCountsText(kind: RuleKind, run: JobRunEntry): string {
  const parts: string[] = [];
  if (kind === 'lifecycle') {
    if (run.objects_deleted) parts.push(`${n(run.objects_deleted)} deleted`);
    if (run.objects_moved) parts.push(`${n(run.objects_moved)} moved`);
    if (run.objects_copied) parts.push(`${n(run.objects_copied)} copied`);
    // A run from before the split stored only the total.
    if (parts.length === 0 && run.objects_processed > 0) parts.push(`${n(run.objects_processed)} acted on`);
  } else {
    if (run.objects_processed) parts.push(`${n(run.objects_processed)} copied`);
    if (run.objects_deleted) parts.push(`${n(run.objects_deleted)} deleted on the destination`);
  }
  if (run.errors) parts.push(`${n(run.errors)} failed`);
  return parts.length > 0 ? parts.join(', ') : 'no object changed';
}

/** The words of a settled run: its status, then its counts. */
export function endedText(kind: RuleKind, run: JobRunEntry): string {
  return `${endedWord(run.status, kind)}: ${runCountsText(kind, run)}`;
}

/** The tone of a settled run. */
export function endedTone(run: Pick<JobRunEntry, 'status' | 'errors'>): 'ok' | 'warn' | 'bad' {
  if (run.status === 'failed') return 'bad';
  if (run.status === 'completed' && run.errors === 0) return 'ok';
  return 'warn';
}

/** The line a rule shows for its run request; null: nothing to say. */
export function runStateText(kind: RuleKind, s: RunState | null): string | null {
  if (!s) return null;
  switch (s.phase) {
    case 'sending':
      return 'Starting the run…';
    case 'refused':
      return `The run did not start. ${s.text}`;
    case 'unknown':
      return 'The proxy did not answer, so it is not known whether the run started. Check Again reads the runs of the rule';
    case 'started':
      return 'The proxy started the run';
    case 'running':
      return 'Running';
    case 'lost':
      return 'The proxy started the run, but it does not show in the runs of the rule. Check Again reads them again';
    case 'ended':
      return endedText(kind, s.run);
  }
}
