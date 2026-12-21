import { describe, expect, test } from 'vitest';
import type { JobRunEntry } from '../adminApi';
import { ApiError } from '../errorHandling';
import { acceptedRunId, endedText, failedRunEvent, FIND_WINDOW_MS, runCountsText, runStateText, runWatched, stepRun, type RunEvent, type RunState } from '../next/ruleRun';

const run = (id: number, status: JobRunEntry['status'], more: Partial<JobRunEntry> = {}): JobRunEntry => ({
  id,
  triggered_by: 'run-now',
  started_at: 100,
  status,
  objects_scanned: 0,
  objects_processed: 0,
  objects_skipped: 0,
  bytes: 0,
  errors: 0,
  ...more,
});
const T = 1_000_000;
const sending: RunState = { phase: 'sending', baseline: 7, at: T };
const started = (runId: number | null): RunState => ({ phase: 'started', baseline: 7, runId, at: T });
const runs = (list: JobRunEntry[], now = T + 1000): RunEvent => ({ type: 'runs', runs: list, now });

describe('ruleRun: the Run Now state machine says only what the server said', () => {
  // [name, from, event, to]
  const table: Array<[string, RunState | null, RunEvent, RunState | null]> = [
    ['send starts from any state', { phase: 'refused', text: 'x' }, { type: 'send', baseline: 7, now: T }, sending],
    ['202 of lifecycle names its run (lifecycle.rs run_now)', sending, { type: 'accepted', runId: 9 }, started(9)],
    ['202 of replication names none (replication.rs: run_id 0)', sending, { type: 'accepted', runId: null }, started(null)],
    ['a refusal: nothing started', sending, { type: 'refused', reason: 'Lifecycle is off' }, { phase: 'refused', text: 'Lifecycle is off' }],
    ['no answer: the outcome is not known', sending, { type: 'no-answer' }, { phase: 'unknown', baseline: 7, at: T }],
    ['a late answer after no-answer changes nothing', { phase: 'unknown', baseline: 7, at: T }, { type: 'accepted', runId: 9 }, { phase: 'unknown', baseline: 7, at: T }],
    ['runs read while sending: no change', sending, runs([run(8, 'running')]), sending],
    ['our run by id, live', started(9), runs([run(9, 'running'), run(8, 'completed')]), { phase: 'running', runId: 9 }],
    ['our run by id, settled', started(9), runs([run(9, 'completed')]), { phase: 'ended', run: run(9, 'completed') }],
    ['another run with a higher id is not ours', started(9), runs([run(10, 'completed')]), started(9)],
    ['no id: the first manual run after the baseline', started(null), runs([run(10, 'running'), run(9, 'running'), run(8, 'completed', { triggered_by: 'scheduler' })]), { phase: 'running', runId: 9 }],
    ['no id: a scheduled run after the baseline is not ours', started(null), runs([run(8, 'running', { triggered_by: 'scheduler' })]), started(null)],
    ['no id: a run at or below the baseline is not ours', started(null), runs([run(7, 'running')]), started(null)],
    ['unknown, then the run shows: it started after all', { phase: 'unknown', baseline: 7, at: T }, runs([run(8, 'running')]), { phase: 'running', runId: 8 }],
    ['unknown stays unknown while no run shows, also after the window', { phase: 'unknown', baseline: 7, at: T }, runs([], T + FIND_WINDOW_MS + 1), { phase: 'unknown', baseline: 7, at: T }],
    ['started, not seen within the window: still waiting', started(null), runs([], T + FIND_WINDOW_MS), started(null)],
    ['started, not seen after the window: lost, not ended', started(null), runs([], T + FIND_WINDOW_MS + 1), { phase: 'lost', baseline: 7, runId: null, at: T }],
    ['lost, then the run shows', { phase: 'lost', baseline: 7, runId: 9, at: T }, runs([run(9, 'failed')]), { phase: 'ended', run: run(9, 'failed') }],
    ['running settles as the server says: paused', { phase: 'running', runId: 9 }, runs([run(9, 'paused')]), { phase: 'ended', run: run(9, 'paused') }],
    ['running stays running when the run drops out of the read', { phase: 'running', runId: 9 }, runs([]), { phase: 'running', runId: 9 }],
    ['ended is final for reads', { phase: 'ended', run: run(9, 'completed') }, runs([run(9, 'running')]), { phase: 'ended', run: run(9, 'completed') }],
    ['no state: a read starts nothing', null, runs([run(9, 'running')]), null],
  ];
  test.each(table)('%s', (_name, from, e, to) => {
    expect(stepRun(from, e)).toEqual(to);
  });

  test('the page reads runs only while the run may come or goes on', () => {
    expect(runWatched(started(9))).toBe(true);
    expect(runWatched({ phase: 'running', runId: 9 })).toBe(true);
    for (const s of [null, sending, { phase: 'unknown', baseline: 7, at: T }, { phase: 'lost', baseline: 7, runId: null, at: T }, { phase: 'ended', run: run(9, 'completed') }] as const) expect(runWatched(s)).toBe(false);
  });

  test('no state claims stopped, finished or a count that the server did not send', () => {
    for (const s of [sending, started(null), { phase: 'unknown', baseline: 7, at: T }, { phase: 'lost', baseline: 7, runId: null, at: T }] as RunState[]) {
      expect(runStateText('lifecycle', s)).not.toMatch(/stopped|finished|completed|\d/i);
    }
    expect(runStateText('lifecycle', { phase: 'unknown', baseline: 7, at: T })).toContain('not known whether the run started');
  });
});

describe('ruleRun: run words', () => {
  test.each([
    // Lifecycle stores deleted, moved and copied apart (lifecycle/worker.rs).
    ['lifecycle', run(1, 'completed', { objects_deleted: 3, objects_moved: 2, objects_copied: 1, objects_processed: 6 }), '3 deleted, 2 moved, 1 copied'],
    ['lifecycle', run(1, 'completed', { objects_processed: 4 }), '4 acted on'],
    // Replication: processed is objects_copied (replication/mod.rs:70).
    ['replication', run(1, 'completed', { objects_processed: 1200, objects_deleted: 2, errors: 1 }), '1,200 copied, 2 deleted on the destination, 1 failed'],
    ['replication', run(1, 'completed'), 'no object changed'],
  ] as const)('%s counts', (kind, r, text) => {
    expect(runCountsText(kind, r)).toBe(text);
  });

  test.each([
    ['completed', 'Completed: no object changed'],
    ['paused', 'Stopped by Pause: no object changed'],
    ['cancelled', 'Stopped by Stop Run: no object changed'],
  ] as const)('%s', (status, text) => {
    expect(endedText('replication', run(1, status))).toBe(text);
  });
});

describe('ruleRun: the answer of the POST', () => {
  test.each([
    ['409 refusal', new ApiError('x', 409), 'refused'],
    // replication.rs:92: a closed backend is 503 with a reason.
    ['503 refusal', new ApiError('x', 503), 'refused'],
    ['500: may have started', new ApiError('x', 500), 'no-answer'],
    ['502 from a gateway: not known', new ApiError('x', 502), 'no-answer'],
    ['network error', new TypeError('Failed to fetch'), 'no-answer'],
  ] as const)('%s', (_n, e, type) => {
    expect(failedRunEvent(e, 'why').type).toBe(type);
  });
  test('run ids', () => {
    expect(acceptedRunId({ run_id: 12 })).toBe(12);
    expect(acceptedRunId({ run_id: 0 })).toBeNull();
    expect(acceptedRunId(null)).toBeNull();
  });
});
