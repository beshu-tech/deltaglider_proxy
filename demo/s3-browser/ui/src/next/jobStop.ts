// The Stop state machine of one run on the Jobs page: it says only what the server said, and no clock ends it. Pure.
// Server: maintenance.rs:718-764 cancel_job (200 cancelled|cancelling, 409), jobs.rs:1074-1094 + lifecycle.rs:130-154 kill (202, 404, 409).
import type { JobRunEntry } from '../adminApi';
import { ApiError } from '../errorHandling';
import { isActiveJobStatus } from '../jobsView';
import { failureText } from './errorText';

export type StopState =
  | { phase: 'sending' }
  | { phase: 'refused'; text: string }
  | { phase: 'not-active' }
  | { phase: 'unknown' }
  /** `byName`: a kill, which stops the rule's running run by the rule name (jobs.rs:1066-1094), not by run id.
   *  `reached`: a read saw this run `cancelling` after the kill, so the stop reached it. */
  | { phase: 'accepted'; immediate: boolean; byName?: true; reached?: true }
  | { phase: 'ended'; status: string; byName?: true; reached?: true }
  | { phase: 'unlisted' };

export type StopEvent =
  | { type: 'send' }
  /** The server's answer: cancel names `cancelled` (the job had not started) or `cancelling`; kill answers `{killing: true}`. */
  | { type: 'answer'; body: unknown }
  /** The POST failed: `refusal` tells a server "no" from no answer. */
  | { type: 'failed'; refusal: StopRefusal }
  /** A read of the run: its status, or null when no read finds it any more. */
  | { type: 'read'; status: string | null };

export type StopRefusal = { kind: 'refused'; text: string } | { kind: 'not-active' } | { kind: 'no-answer' };

/** A failed POST: 409 = the run is not active; another 4xx or a 503 = the server said no; else no answer. */
export function stopRefusal(e: unknown): StopRefusal {
  if (e instanceof ApiError && e.status === 409) return { kind: 'not-active' };
  if (e instanceof ApiError && ((e.status >= 400 && e.status < 500) || e.status === 503))
    return { kind: 'refused', text: failureText(e, 'The proxy refused the stop').replace(/\.$/, '') };
  return { kind: 'no-answer' };
}

export function stepStop(s: StopState | null, e: StopEvent): StopState | null {
  if (e.type === 'send') return { phase: 'sending' };
  if (!s) return s;
  if (e.type === 'answer') {
    if (s.phase !== 'sending') return s;
    const body = e.body as { status?: unknown; killing?: unknown } | null;
    if (body?.killing === true) return { phase: 'accepted', immediate: false, byName: true };
    return { phase: 'accepted', immediate: body?.status === 'cancelled' };
  }
  if (e.type === 'failed') {
    if (s.phase !== 'sending') return s;
    if (e.refusal.kind === 'refused') return { phase: 'refused', text: e.refusal.text };
    return { phase: e.refusal.kind === 'not-active' ? 'not-active' : 'unknown' };
  }
  // A read: while the POST is out or after a refusal it says nothing about this stop; an ended run stays ended,
  // and so does a job the server reported `cancelled` before it ran (a read would lose that fact).
  if (s.phase === 'sending' || s.phase === 'refused' || s.phase === 'ended' || (s.phase === 'accepted' && s.immediate)) return s;
  if (e.status === null) return { phase: 'unlisted' };
  if (!isActiveJobStatus(e.status)) {
    if (s.phase !== 'accepted' || !s.byName) return { phase: 'ended', status: e.status };
    return s.reached ? { phase: 'ended', status: e.status, byName: true, reached: true } : { phase: 'ended', status: e.status, byName: true };
  }
  if (e.status === 'cancelling' && s.phase === 'accepted' && s.byName && !s.reached) return { ...s, reached: true };
  // Still active: `cancelling` says that a stop arrived (this one, or one before it that made a repeat a 409).
  if (e.status === 'cancelling' && s.phase !== 'accepted') return { phase: 'accepted', immediate: false };
  if (s.phase === 'unlisted') return { phase: 'unknown' };
  return s;
}

/** Retry sends the stop again: only when no answer came. A repeat cancel of a stopping job is a 409, never a second stop (status.rs:136-137). */
export function stopRetryable(s: StopState | null): boolean {
  return s?.phase === 'unknown';
}

/** The line the detail shows for the stop; `ended` names the status in words given by the page. */
export function stopLine(s: StopState | null, noun: 'job' | 'run', statusWord: (status: string) => string): string | null {
  if (!s) return null;
  switch (s.phase) {
    case 'sending':
      return 'Sending the stop…';
    case 'refused':
      return `The ${noun} did not stop. ${s.text}`;
    case 'not-active':
      return `The proxy did not take this stop: the ${noun} was not running or waiting when it arrived. It ended, or a stop was already under way`;
    case 'unknown':
      return `The proxy did not answer, so it is not known whether the stop arrived. Retry Stop sends it again; Check Again reads the ${noun} again`;
    case 'accepted':
      return s.immediate
        ? 'Stopped. The job was waiting, so it ended before it changed any further object'
        : `The proxy is stopping the ${noun}`;
    case 'ended':
      if (!s.byName || s.status === 'cancelled') return `The ${noun} ended: ${statusWord(s.status)}`;
      // A run that was seen stopping can still settle completed or failed before its next stop check (worker.rs settle_run).
      return s.reached
        ? `The ${noun} ended: ${statusWord(s.status)}. The stop reached it, but it came to its end before the stop took effect`
        : `The ${noun} ended: ${statusWord(s.status)}. The proxy stops the running run of a rule by the rule name, so the stop may have reached a newer run of this rule`;
    case 'unlisted':
      return `The ${noun} is no longer listed, so the page cannot tell how it ended`;
  }
}

/**
 * Kill acts on the running run of a rule by its name (jobs.rs:1074-1094), not on a run id. The page sends it only when
 * the newest run of the rule is this run and it still runs; else it says what it read.
 */
export function killCheck(runs: readonly JobRunEntry[], runId: number): { send: true } | { send: false; events: StopEvent[] } {
  const newest = runs[0];
  if (newest?.id === runId && newest.status === 'running') return { send: true };
  const mine = runs.find((r) => r.id === runId);
  // A stop is already under way (status.rs:136-137): follow it, never call it refused.
  if (mine?.status === 'cancelling')
    return { send: false, events: [{ type: 'failed', refusal: { kind: 'not-active' } }, { type: 'read', status: 'cancelling' }] };
  if (mine && !isActiveJobStatus(mine.status))
    return { send: false, events: [{ type: 'failed', refusal: { kind: 'not-active' } }, { type: 'read', status: mine.status }] };
  const text = mine ? 'The run is not running yet, so the page did not send the stop' : 'Another run of this rule is the newest one, so the page did not send the stop';
  return { send: false, events: [{ type: 'failed', refusal: { kind: 'refused', text } }] };
}

/** The text of a failed Remove: no answer leaves the outcome open. */
export function removeFailure(e: unknown): string {
  if (e instanceof ApiError && e.status === 404) return 'The proxy no longer lists this job';
  if (e instanceof ApiError && e.status >= 400 && e.status < 500) return failureText(e, 'The proxy refused the removal').replace(/\.$/, '');
  return 'The proxy did not answer, so it is not known whether the job was removed. Close this dialog and read the list again';
}

/** How long the page waits for the answer of a stop (its check read and its POST together): then it says the outcome is unknown. */
export const STOP_ANSWER_MS = 15_000;
