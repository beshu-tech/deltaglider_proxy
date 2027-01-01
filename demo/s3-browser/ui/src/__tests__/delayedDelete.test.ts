import { describe, expect, test } from 'vitest';
import { ApiError } from '../errorHandling';
import {
  UNDO_DELAY_SECS, UNDO_MAX_OBJECTS, deletedNothing, deletedTitle, notSentTitle, pendingDeletes, newRequestId, pendingTitle, reportPlan, resultTitle, sendFailure, settled, startedJob, undoable, undoFailedTitle, undoOutcome, undoTitle,
} from '../next/delayedDelete';
import type { MaintenanceJobView } from '../maintenanceStatus';

describe('delete with Undo', () => {
  test('only objects of one page go with Undo; a folder or a larger delete asks first', () => {
    expect(UNDO_DELAY_SECS).toBe(30);
    expect(undoable(0, 1)).toBe(true);
    expect(undoable(0, UNDO_MAX_OBJECTS)).toBe(true);
    expect(undoable(0, UNDO_MAX_OBJECTS + 1)).toBe(false);
    expect(undoable(1, 0)).toBe(false);
    expect(undoable(1, 3)).toBe(false);
    expect(undoable(0, 0)).toBe(false);
  });

  test('the toast counts the objects', () => {
    expect(deletedTitle(1)).toBe('1 object deleted');
    expect(deletedTitle(1200)).toBe('1,200 objects deleted');
  });

  test('a failure tells apart offline, an expired session, a refusal and no answer', () => {
    const expired = new ApiError('x', 401);
    const refused = new ApiError('x', 409, 'conflict', 'a maintenance job holds the bucket');
    expect(sendFailure(expired, true)).toBe('expired');
    expect(sendFailure(refused, true)).toBe('refused');
    expect(sendFailure(new TypeError('Failed to fetch'), false)).toBe('offline');
    expect(sendFailure(new TypeError('Failed to fetch'), true)).toBe('unknown');
    expect(notSentTitle('offline', null)).toBe('Nothing was deleted because you are offline');
    expect(notSentTitle('unknown', null)).toBe('The server did not answer, so the delete may or may not run');
    expect(notSentTitle('refused', refused)).toMatch(/^Nothing was deleted\. .*maintenance job/);
    expect(notSentTitle('refused', refused)).not.toMatch(/\.$/);
  });

  test('a cancel says whether it came in time', () => {
    expect(undoTitle({ kind: 'undone' })).toBe('Delete undone');
    expect(undoTitle({ kind: 'late', deleted: 0 })).toBe('Delete undone');
    expect(undoTitle({ kind: 'late', deleted: 1 })).toBe('Undo came too late: 1 object was deleted');
    expect(undoTitle({ kind: 'late', deleted: 4 })).toBe('Undo came too late: 4 objects were deleted');
    expect(undoTitle({ kind: 'ran', deleted: 3 })).toBe('Undo came too late: 3 objects were deleted');
    expect(undoTitle({ kind: 'ran', deleted: 0 })).toBe('Undo came too late, but no object was deleted');
  });

  test('a cancel that did not reach the server says whether the delete ran', () => {
    const expired = new ApiError('x', 401);
    expect(undoFailedTitle('expired', expired, 10_000, 5_000, '10:00:10')).toBe(
      'Undo failed because your session expired; the objects will be deleted at 10:00:10',
    );
    expect(undoFailedTitle('expired', expired, 10_000, 12_000, '10:00:10')).toBe('Undo failed because your session expired; the delete ran at 10:00:10');
    expect(undoFailedTitle('offline', null, 10_000, 5_000, '10:00:10')).toBe('Undo did not reach the server; the objects will be deleted at 10:00:10');
    expect(undoFailedTitle('unknown', null, 10_000, 5_000, '10:00:10')).toBe('The server did not answer the Undo; the objects will be deleted at 10:00:10');
  });

  test('the result after the job names what was kept or failed, and nothing when all went', () => {
    expect(settled('queued')).toBe(false);
    expect(settled('running')).toBe(false);
    expect(settled('completed')).toBe(true);
    expect(resultTitle({ objects_done: 2, objects_failed: 0, objects_skipped_changed: 0 }, 2)).toBeNull();
    expect(resultTitle({ objects_done: 1, objects_failed: 0, objects_skipped_changed: 1 }, 2)).toBe('1 object changed during the wait and was kept');
    expect(resultTitle({ objects_done: 0, objects_failed: 2, objects_skipped_changed: 0 }, 2)).toBe('2 objects could not be deleted');
    expect(resultTitle({ objects_done: 1, objects_failed: 0 }, 3)).toBe('Only 1 of 3 objects was deleted');
  });

  test('a stopped job says that no object went, and why when the server says (R61-3)', () => {
    const why = 'AccessDenied: the user who started this job is disabled, gone or changed (an IAM sync or a backup restore can change it); start the job again as that user';
    expect(resultTitle({ objects_done: 0, objects_failed: 0 }, 1)).toBe('No object was deleted');
    expect(resultTitle({ objects_done: 0, objects_failed: 0 }, 3)).toBe('No object was deleted');
    expect(resultTitle({ objects_done: 0, objects_failed: 0, stop_reason: why }, 1)).toBe(
      'No object was deleted. The user who started this job is disabled, gone or changed (an IAM sync or a backup restore can change it); start the job again as that user',
    );
    expect(resultTitle({ objects_done: 2, objects_failed: 0, stop_reason: why }, 3)).toMatch(/^Only 2 of 3 objects were deleted\. The user who started/);
  });

  test('a gateway error or no status (502, 504, 0) is not a refusal: the job may have started', () => {
    for (const status of [0, 502, 504]) expect(sendFailure(new ApiError('x', status), true)).toBe('unknown');
    expect(sendFailure(new ApiError('x', 0), false)).toBe('offline');
    expect(sendFailure(new ApiError('x', 503), true)).toBe('refused');
  });

  test('an Undo whose outcome is unknown says so', () => {
    expect(undoTitle({ kind: 'unknown' })).toBe('Undo may have come too late; the list shows what the server holds');
  });

  const job = (over: Partial<MaintenanceJobView>): MaintenanceJobView => ({
    id: 7, kind: 'delete', bucket: 'b', status: 'queued', phase: 'deleting', objects_total: 2, objects_done: 0, objects_skipped: 0,
    objects_failed: 0, bytes_done: 0, percent: null, triggered_by: 'dana', not_before: 110, created_at: 100, started_at: null, finished_at: null,
    may_cancel: true, own: true, ...over,
  });

  test('the waiting deletes of this session: its own queued delete jobs with a not_before to come', () => {
    const jobs = [
      job({}), job({ id: 8, not_before: undefined }), job({ id: 9, status: 'running' }), job({ id: 10, kind: 'copy' }), job({ id: 11, may_cancel: false }),
      job({ id: 12, not_before: 99 }), job({ id: 13, own: false }), job({ id: 14, own: undefined }),
    ];
    expect(pendingDeletes(jobs, 105).map((j) => j.id)).toEqual([7]);
    expect(pendingTitle(1, '10:00:00')).toBe('1 object will be deleted at 10:00:00');
    expect(pendingTitle(3, '10:00:00')).toBe('3 objects will be deleted at 10:00:00');
  });

  test('a start with no answer is settled only by its own job of the same request id, whatever the clocks say', () => {
    const jobs = [
      job({ id: 7, request_id: 'r-a', created_at: 100 }), job({ id: 8, request_id: 'r-b', created_at: 10 }),
      job({ id: 9, request_id: 'r-c', own: false }), job({ id: 10, request_id: 'r-d', status: 'running' }), job({ id: 11, request_id: 'r-e', kind: 'copy' }),
    ];
    expect(startedJob(jobs, 'r-b')?.id).toBe(8);
    expect(startedJob(jobs, 'r-a')?.id).toBe(7);
    expect(startedJob(jobs, 'r-c')).toBeNull();
    expect(startedJob(jobs, 'r-d')?.id).toBe(10);
    expect(startedJob(jobs, 'r-e')).toBeNull();
    expect(startedJob(jobs, 'r-none')).toBeNull();
  });

  test('after a cancel with no clear answer, the job read says what happened', () => {
    expect(undoOutcome(job({ status: 'cancelled' }))).toEqual({ kind: 'late', deleted: 0 });
    expect(undoOutcome(job({ status: 'cancelled', objects_done: 2 }))).toEqual({ kind: 'late', deleted: 2 });
    expect(undoOutcome(job({ status: 'completed', objects_done: 2 }))).toEqual({ kind: 'ran', deleted: 2 });
    expect(undoOutcome(job({ status: 'failed', objects_done: 1 }))).toEqual({ kind: 'ran', deleted: 1 });
    expect(undoOutcome(job({ status: 'queued' }))).toBe('waiting');
    expect(undoOutcome(job({ status: 'running' }))).toBe('running');
    expect(undoOutcome(job({ status: 'cancelling' }))).toBe('running');
  });

  test('only a job cancelled before it deleted anything brings its rows back', () => {
    expect(deletedNothing({ status: 'cancelled', objects_done: 0 })).toBe(true);
    expect(deletedNothing({ status: 'cancelled', objects_done: 1 })).toBe(false);
    expect(deletedNothing({ status: 'completed', objects_done: 0 })).toBe(false);
  });

  test('a request id is 32 hex characters, new on each press', () => {
    const a = newRequestId();
    expect(a).toMatch(/^[0-9a-f]{32}$/);
    expect(newRequestId()).not.toBe(a);
  });
});

describe('the result of a delete job', () => {
  const quiet = { liveElsewhere: false, repeats: false };
  test('with no other Undo window open, the result shows; a plain one only closes the first toast', () => {
    expect(reportPlan([], '1 object deleted', { ...quiet, repeats: true })).toEqual({ show: '1 object deleted', held: [] });
    expect(reportPlan([], 'Only 1 of 2 objects were deleted', quiet)).toEqual({ show: 'Only 1 of 2 objects were deleted', held: [] });
  });
  test('while another delete waits for its Undo, nothing shows; a plain repeat is dropped, any other result is kept', () => {
    const live = { liveElsewhere: true, repeats: true };
    expect(reportPlan([], '2 objects deleted', live)).toEqual({ show: null, held: [] });
    expect(reportPlan([], '1 object could not be deleted', { ...live, repeats: false })).toEqual({ show: null, held: ['1 object could not be deleted'] });
  });
  test('held results show together once no other Undo window is open', () => {
    expect(reportPlan(['a'], 'b', quiet)).toEqual({ show: 'a; b', held: [] });
    expect(reportPlan(['a'], '1 object deleted', { ...quiet, repeats: true })).toEqual({ show: 'a', held: [] });
  });
  test('an Undo answer shows at once and keeps the held results for later', () => {
    expect(reportPlan(['a'], 'Delete undone', { liveElsewhere: true, repeats: false, force: true })).toEqual({ show: 'Delete undone', held: ['a'] });
  });
});
