// The words and rules of a delete with Undo (#216): a server delete job that waits UNDO_DELAY_SECS. Pure.
import { ApiError, isSessionExpired } from '../errorHandling';
import type { MaintenanceJobView } from '../maintenanceStatus';
import { failureText } from './errorText';
import { failureReason } from '../failureReason';

/** The wait of the server job, and the life of its Undo toast and of Ctrl+Z. */
export const UNDO_DELAY_SECS = 30;
/** The most objects that a delete with Undo takes: one page of the server job. A larger delete asks first. */
export const UNDO_MAX_OBJECTS = 1000;

/** A delete with Undo: only objects (no folder), at most one page of them. */
export function undoable(folders: number, objects: number): boolean {
  return folders === 0 && objects > 0 && objects <= UNDO_MAX_OBJECTS;
}

const objects = (n: number) => `${n.toLocaleString('en-US')} ${n === 1 ? 'object' : 'objects'}`;

/** The toast of a started delete. */
export function deletedTitle(n: number): string {
  return `${objects(n)} deleted`;
}

/**
 * What a delete's own toast does when its job ends. One toast shows at a time, so while another
 * delete's Undo window is open the result waits (`held`); a result that repeats the first toast is dropped.
 */
export function reportPlan(held: readonly string[], title: string, o: { liveElsewhere: boolean; repeats: boolean; force?: boolean }): { show: string | null; held: string[] } {
  const items = o.repeats ? [] : [title];
  if (o.liveElsewhere && !o.force) return { show: null, held: [...held, ...items] };
  const all = [...held, ...items];
  if (o.liveElsewhere) return { show: title, held: [...held] };
  return { show: all.length > 0 ? all.join('; ') : title, held: [] };
}

/** The result line when no end of a delete was seen: the list shows what the server holds. */
export const DELETE_OUTCOME_UNKNOWN = 'The outcome of the delete is unknown; the list shows what the server holds';

/** Why a request failed: it did not leave (offline), the session ended, the server refused, or no answer came. */
export type SendFailure = 'offline' | 'expired' | 'refused' | 'unknown';

/** Statuses that do not say whether the server acted: no answer (0) or a gateway's (502, 504). */
const NO_VERDICT = new Set([0, 502, 504]);

export function sendFailure(err: unknown, online: boolean): SendFailure {
  if (isSessionExpired(err)) return 'expired';
  if (err instanceof ApiError && !NO_VERDICT.has(err.status)) return 'refused';
  return online ? 'unknown' : 'offline';
}

/** The toast when the delete job did not start, or may not have. */
export function notSentTitle(kind: SendFailure, err: unknown): string {
  switch (kind) {
    case 'offline':
      return 'Nothing was deleted because you are offline';
    case 'expired':
      return 'Nothing was deleted because your session expired; sign in, then delete again';
    case 'unknown':
      return 'The server did not answer, so the delete may or may not run';
    case 'refused':
      return `Nothing was deleted. ${failureText(err, 'The delete cannot start').replace(/\.$/, '')}`;
  }
}

/** How a cancel ended: before the job ran, while it ran, after it ended (`deleted` objects went), or not known. */
export type UndoResult = { kind: 'undone' } | { kind: 'late'; deleted: number } | { kind: 'ran'; deleted: number } | { kind: 'unknown' };

export function undoTitle(r: UndoResult): string {
  if (r.kind === 'unknown') return 'Undo may have come too late; the list shows what the server holds';
  if (r.kind === 'undone' || (r.kind === 'late' && r.deleted === 0)) return 'Delete undone';
  if (r.deleted === 0) return 'Undo came too late, but no object was deleted';
  return `Undo came too late: ${objects(r.deleted)} ${r.deleted === 1 ? 'was' : 'were'} deleted`;
}

/**
 * What the job says after a cancel with no clear answer (409, or none): a result when it ended,
 * `waiting` when the cancel did not land, `running` while it runs.
 */
export function undoOutcome(job: Pick<MaintenanceJobView, 'status' | 'objects_done'>): UndoResult | 'waiting' | 'running' {
  if (job.status === 'cancelled') return { kind: 'late', deleted: job.objects_done };
  if (job.status === 'completed' || job.status === 'failed') return { kind: 'ran', deleted: job.objects_done };
  return job.status === 'queued' ? 'waiting' : 'running';
}

/** The toast when the cancel did not reach the server: whether the delete ran, or when it runs. */
export function undoFailedTitle(kind: SendFailure, err: unknown, notBeforeMs: number, nowMs: number, time: string): string {
  const why =
    kind === 'expired'
      ? 'Undo failed because your session expired'
      : kind === 'refused'
        ? `Undo failed. ${failureText(err, 'The cancel was refused').replace(/\.$/, '')}`
        : kind === 'unknown'
          ? 'The server did not answer the Undo'
          : 'Undo did not reach the server';
  return nowMs < notBeforeMs ? `${why}; the objects will be deleted at ${time}` : `${why}; the delete ran at ${time}`;
}

/** A job whose rows come back: cancelled before it deleted any object. */
export function deletedNothing(job: Pick<MaintenanceJobView, 'status' | 'objects_done'>): boolean {
  return job.status === 'cancelled' && job.objects_done === 0;
}

/** A job that ended: still running or queued is not settled. */
export function settled(status: string): boolean {
  return status === 'completed' || status === 'failed' || status === 'cancelled';
}

/** The fixed stop sentence of the server, as a sentence ("AccessDenied: the user …" → "The user …"). */
function stopSentence(reason: string): string {
  const text = failureReason(reason).replace(/^AccessDenied:\s*/, '');
  return text.charAt(0).toUpperCase() + text.slice(1);
}

/** The toast after the job ended; null when every object went (the first toast said so). */
export function resultTitle(job: Pick<MaintenanceJobView, 'objects_done' | 'objects_failed' | 'objects_skipped_changed' | 'stop_reason'> & { reason?: string | null }, n: number): string | null {
  const changed = job.objects_skipped_changed ?? 0;
  const failed = job.objects_failed;
  if (changed === 0 && failed === 0 && job.objects_done >= n) return null;
  const parts = [
    changed > 0 ? `${objects(changed)} changed during the wait and ${changed === 1 ? 'was' : 'were'} kept` : '',
    failed > 0 ? `${objects(failed)} could not be deleted` : '',
  ].filter(Boolean);
  if (parts.length === 0) {
    const lead = job.objects_done === 0 ? 'No object was deleted' : `Only ${job.objects_done.toLocaleString('en-US')} of ${objects(n)} ${job.objects_done === 1 ? 'was' : 'were'} deleted`;
    return job.stop_reason ? `${lead}. ${stopSentence(job.stop_reason)}` : lead;
  }
  // The reason of the failures, as an upload gives it ("You do not have permission to do this.").
  const why = failed > 0 && job.reason ? `. ${job.reason}` : '';
  return `${parts.join('; ')}${why}`;
}

/** This session's deletes that still wait for their Undo: its own queued delete jobs whose `not_before` is to come. */
export function pendingDeletes(jobs: readonly MaintenanceJobView[], nowSecs: number): MaintenanceJobView[] {
  return jobs.filter((j) => j.kind === 'delete' && j.status === 'queued' && j.own === true && j.may_cancel !== false && j.not_before !== undefined && j.not_before > nowSecs);
}

/** The notice of a delete that waits (after a reload, or when another toast took the Undo's place). */
export function pendingTitle(n: number, time: string): string {
  return `${objects(n)} will be deleted at ${time}`;
}

/** A random id of one press of Delete: the server gives a repeated start with it the same job. */
export function newRequestId(): string {
  const bytes = new Uint8Array(16);
  crypto.getRandomValues(bytes);
  return Array.from(bytes, (b) => b.toString(16).padStart(2, '0')).join('');
}

/** The job of a start that got no answer: this session's delete job of the same request id. No clock compare. */
export function startedJob(jobs: readonly MaintenanceJobView[], requestId: string): MaintenanceJobView | null {
  return jobs.find((j) => j.kind === 'delete' && j.own === true && j.request_id === requestId) ?? null;
}
