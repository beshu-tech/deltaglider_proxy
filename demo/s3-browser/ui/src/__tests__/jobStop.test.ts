import { describe, expect, test } from 'vitest';
import { ApiError } from '../errorHandling';
import { removeFailure, stepStop, stopLine, stopRefusal, stopRetryable, type StopEvent, type StopState } from '../next/jobStop';

const send: StopEvent = { type: 'send' };
const answer = (status: string): StopEvent => ({ type: 'answer', body: { status } });
const read = (status: string | null): StopEvent => ({ type: 'read', status });
/** The kill answer (jobs.rs kill_run): it names the run and no status. */
const killed: StopEvent = { type: 'answer', body: { killing: true, run_id: 4 } };
const fail = (e: unknown): StopEvent => ({ type: 'failed', refusal: stopRefusal(e) });
const run = (...events: StopEvent[]) => events.reduce<StopState | null>(stepStop, null);

/** Every transition of the Stop machine: events from no state, and the state they end in. No clock moves it. */
const TABLE: Array<[string, StopEvent[], StopState | null]> = [
  ['nothing before a send', [read('cancelled')], null],
  ['sending ignores reads', [send, read('cancelled')], { phase: 'sending' }],
  ['200 cancelled: the queued job ended at once', [send, answer('cancelled')], { phase: 'accepted', immediate: true }],
  ['200 cancelled is the end: a later read keeps it', [send, answer('cancelled'), read('cancelled'), read(null)], { phase: 'accepted', immediate: true }],
  ['200 cancelling', [send, answer('cancelling')], { phase: 'accepted', immediate: false }],
  ['202 killing', [send, answer('killing')], { phase: 'accepted', immediate: false }],
  ['409: not active', [send, fail(new ApiError('x', 409))], { phase: 'not-active' }],
  ['403: refused', [send, fail(new ApiError('Forbidden', 403, undefined, 'admin only'))], { phase: 'refused', text: 'Admin only' }],
  ['503: refused', [send, fail(new ApiError('busy', 503, undefined, 'busy'))], { phase: 'refused', text: 'Busy' }],
  ['502: no answer', [send, fail(new ApiError('bad gateway', 502))], { phase: 'unknown' }],
  ['network: no answer', [send, fail(new TypeError('Failed to fetch'))], { phase: 'unknown' }],
  ['accepted, still running: stays', [send, answer('cancelling'), read('running')], { phase: 'accepted', immediate: false }],
  ['accepted, then ended', [send, answer('cancelling'), read('cancelled')], { phase: 'ended', status: 'cancelled' }],
  ['a migrate stop in cleanup ends completed', [send, answer('cancelling'), read('completed')], { phase: 'ended', status: 'completed', late: true }],
  ['unknown, read cancelling: the stop arrived', [send, fail(new TypeError('x')), read('cancelling')], { phase: 'accepted', immediate: false }],
  ['unknown, read running: still unknown', [send, fail(new TypeError('x')), read('running')], { phase: 'unknown' }],
  ['unknown, read ended', [send, fail(new TypeError('x')), read('failed')], { phase: 'ended', status: 'failed' }],
  ['not active, read cancelling: a stop is under way', [send, fail(new ApiError('x', 409)), read('cancelling')], { phase: 'accepted', immediate: false }],
  ['vanished from every read: unlisted, never completed', [send, answer('cancelling'), read(null)], { phase: 'unlisted' }],
  ['unlisted, seen again active: unknown', [send, answer('cancelling'), read(null), read('running')], { phase: 'unknown' }],
  ['unlisted, seen again ended', [send, answer('cancelling'), read(null), read('cancelled')], { phase: 'ended', status: 'cancelled' }],
  ['ended stays ended', [send, answer('cancelling'), read('cancelled'), read(null)], { phase: 'ended', status: 'cancelled' }],
  ['refused ignores reads', [send, fail(new ApiError('x', 403, undefined, 'admin only')), read('cancelled')], { phase: 'refused', text: 'Admin only' }],
  ['a late answer after a failure changes nothing', [send, fail(new TypeError('x')), answer('cancelled')], { phase: 'unknown' }],
  ['a second send starts again', [send, fail(new TypeError('x')), send], { phase: 'sending' }],
  ['kill accepted', [send, killed], { phase: 'accepted', immediate: false }],
  ['kill accepted, run cancelled', [send, killed, read('cancelling'), read('cancelled')], { phase: 'ended', status: 'cancelled' }],
  ['kill accepted, run completed: the run came to its end first', [send, killed, read('completed')], { phase: 'ended', status: 'completed', late: true }],
];

describe('Stop transitions', () => {
  test.each(TABLE)('%s', (_name, events, end) => {
    expect(run(...events)).toEqual(end);
  });

  test('many reads of a running job never end the stop: no clock, no guess', () => {
    const s = run(send, answer('cancelling'), ...Array.from({ length: 500 }, () => read('running')));
    expect(s).toEqual({ phase: 'accepted', immediate: false });
  });
});

describe('Stop lines', () => {
  const word = (s: string) => `«${s}»`;
  test.each<[StopState, string]>([
    [{ phase: 'sending' }, 'Sending the stop…'],
    [{ phase: 'refused', text: 'Admin only' }, 'The job did not stop. Admin only'],
    [{ phase: 'not-active' }, 'The proxy did not take this stop: the job was not running or waiting when it arrived. It ended, or a stop was already under way'],
    [{ phase: 'unknown' }, 'The proxy did not answer, so it is not known whether the stop arrived. Retry Stop sends it again; Check Again reads the job again'],
    [{ phase: 'accepted', immediate: true }, 'Stopped. The job was waiting, so it ended before it changed any further object'],
    [{ phase: 'accepted', immediate: false }, 'The proxy is stopping the job'],
    [{ phase: 'ended', status: 'cancelled' }, 'The job ended: «cancelled»'],
    [{ phase: 'unlisted' }, 'The job is no longer listed, so the page cannot tell how it ended'],
  ])('%j', (s, text) => {
    expect(stopLine(s, 'job', word)).toBe(text);
  });

  test('a rule run that ended before its stop took effect says so; a job has its own note', () => {
    const late: StopState = { phase: 'ended', status: 'completed', late: true };
    expect(stopLine(late, 'run', word)).toBe('The run ended: «completed». The stop reached it, but it came to its end before the stop took effect');
    expect(stopLine(late, 'job', word)).toBe('The job ended: «completed»');
  });

  test('retry only where no answer came', () => {
    expect(stopRetryable({ phase: 'unknown' })).toBe(true);
    expect(stopRetryable({ phase: 'not-active' })).toBe(false);
    expect(stopRetryable({ phase: 'refused', text: 'x' })).toBe(false);
  });
});

describe('Remove failures', () => {
  test('404, 409, no answer', () => {
    expect(removeFailure(new ApiError('x', 404))).toBe('The proxy no longer lists this job');
    expect(removeFailure(new ApiError('Conflict', 409, undefined, 'the job is still active: cancel it first'))).toBe('The job is still active: cancel it first');
    expect(removeFailure(new TypeError('Failed to fetch'))).toMatch(/^The proxy did not answer, so it is not known whether the job was removed/);
  });
});
