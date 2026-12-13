import { describe, expect, test } from 'vitest';
import { ApiError } from '../errorHandling';
import {
  UNDO_DELAY_SECS, UNDO_MAX_OBJECTS, deletedTitle, notSentTitle, resultTitle, sendFailure, settled, undoable, undoFailedTitle, undoTitle,
} from '../next/delayedDelete';

describe('delete with Undo', () => {
  test('only objects of one page go with Undo; a folder or a larger delete asks first', () => {
    expect(UNDO_DELAY_SECS).toBe(10);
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
    expect(undoTitle({ kind: 'ran' })).toBe('Undo came too late: the delete already ran');
  });

  test('a cancel that did not reach the server says whether the delete ran', () => {
    const expired = new ApiError('x', 401);
    expect(undoFailedTitle('expired', expired, 10_000, 5_000, '10:00:10')).toBe(
      'Undo failed because your session expired; the objects will be deleted at 10:00:10',
    );
    expect(undoFailedTitle('expired', expired, 10_000, 12_000, '10:00:10')).toBe('Undo failed because your session expired; the delete ran at 10:00:10');
    expect(undoFailedTitle('offline', null, 10_000, 5_000, '10:00:10')).toBe('Undo did not reach the server; the objects will be deleted at 10:00:10');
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
});
