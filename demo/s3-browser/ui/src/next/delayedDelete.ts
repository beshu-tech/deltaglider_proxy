// The words and rules of a delete with Undo (#216): a server delete job that waits UNDO_DELAY_SECS. Pure.
import { ApiError, isSessionExpired } from '../errorHandling';
import type { MaintenanceJobView } from '../maintenanceStatus';
import { failureText } from './errorText';

/** The wait of the server job, equal to the life of the Undo toast. */
export const UNDO_DELAY_SECS = 10;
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

/** Why a request failed: it did not leave (offline), the session ended, the server refused, or no answer came. */
export type SendFailure = 'offline' | 'expired' | 'refused' | 'unknown';

export function sendFailure(err: unknown, online: boolean): SendFailure {
  if (isSessionExpired(err)) return 'expired';
  if (err instanceof ApiError) return 'refused';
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

/** How a cancel ended: before the job ran, while it ran (`deleted` objects went), or after it ended. */
export type UndoResult = { kind: 'undone' } | { kind: 'late'; deleted: number } | { kind: 'ran' };

export function undoTitle(r: UndoResult): string {
  if (r.kind === 'undone' || (r.kind === 'late' && r.deleted === 0)) return 'Delete undone';
  if (r.kind === 'late') return `Undo came too late: ${objects(r.deleted)} ${r.deleted === 1 ? 'was' : 'were'} deleted`;
  return 'Undo came too late: the delete already ran';
}

/** The toast when the cancel did not reach the server: whether the delete ran, or when it runs. */
export function undoFailedTitle(kind: SendFailure, err: unknown, notBeforeMs: number, nowMs: number, time: string): string {
  const why =
    kind === 'expired'
      ? 'Undo failed because your session expired'
      : kind === 'refused'
        ? `Undo failed. ${failureText(err, 'The cancel was refused').replace(/\.$/, '')}`
        : 'Undo did not reach the server';
  return nowMs < notBeforeMs ? `${why}; the objects will be deleted at ${time}` : `${why}; the delete ran at ${time}`;
}

/** A job that ended: still running or queued is not settled. */
export function settled(status: string): boolean {
  return status === 'completed' || status === 'failed' || status === 'cancelled';
}

/** The toast after the job ended; null when every object went (the first toast said so). */
export function resultTitle(job: Pick<MaintenanceJobView, 'objects_done' | 'objects_failed' | 'objects_skipped_changed'>, n: number): string | null {
  const changed = job.objects_skipped_changed ?? 0;
  const failed = job.objects_failed;
  if (changed === 0 && failed === 0 && job.objects_done >= n) return null;
  const parts = [
    changed > 0 ? `${objects(changed)} changed during the wait and ${changed === 1 ? 'was' : 'were'} kept` : '',
    failed > 0 ? `${objects(failed)} could not be deleted` : '',
  ].filter(Boolean);
  if (parts.length === 0) return `Only ${job.objects_done} of ${objects(n)} ${job.objects_done === 1 ? 'was' : 'were'} deleted`;
  return parts.join('; ');
}
