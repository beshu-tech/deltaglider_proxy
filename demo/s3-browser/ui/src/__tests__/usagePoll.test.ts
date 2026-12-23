// Regression guard for COMPUTE-SIZE-POLL-FOREVER: the folder-size poll was a
// setInterval(async) that swallowed every error, so an expired session or a
// 403 polled every 2s forever. usagePollStep decides after each poll: done /
// retry / fail — retries are bounded, and the started run's end decides.
import assert from 'node:assert/strict';
import { test } from 'vitest';
import { usagePollStep, type UsagePollStep } from '../usagePoll';
import { ApiError } from '../errorHandling';
import type { PrefixUsage, ScanRun } from '../adminApi';

const JOB = 7;
const usage = (last_run: ScanRun | null): PrefixUsage => ({
  bucket: 'releases', prefix: 'v2/', scan: null, children: [], running: null, last_run,
});
const RUNNING = usage({ job_id: JOB, status: 'running' });
const DONE = usage({ job_id: JOB, status: 'completed', note: '3 objects' });

test('the run that the click started decides: completed → done, any other end → fail with why', () => {
  assert.deepEqual(usagePollStep(1, JOB, { result: DONE }), { kind: 'done' });
  assert.deepEqual(usagePollStep(1, JOB, { result: usage({ job_id: JOB, status: 'failed', note: 'listing failed: SlowDown' }) }), {
    kind: 'fail',
    error: 'The size scan stopped: listing failed: SlowDown',
  });
  assert.deepEqual(usagePollStep(1, JOB, { result: usage({ job_id: JOB, status: 'cancelled' }) }), {
    kind: 'fail',
    error: 'The size scan stopped: the scan was cancelled',
  });
});

test('an older run, no run yet, or an active run → retry', () => {
  assert.equal(usagePollStep(1, JOB, { result: usage({ job_id: JOB - 1, status: 'completed' }) }).kind, 'retry');
  assert.equal(usagePollStep(1, JOB, { result: usage(null) }).kind, 'retry');
  assert.equal(usagePollStep(1, JOB, { result: RUNNING }).kind, 'retry');
});

test('no usage (no admin session, no jobs database) stops at once', () => {
  assert.deepEqual(usagePollStep(1, JOB, { result: null }), {
    kind: 'fail',
    error: 'Folder sizes are not available on this server.',
  });
});

// The budget is module-private; find it by probing, and pin its range.
function findMaxAttempts(): number {
  let attempts = 1;
  while (usagePollStep(attempts, JOB, { result: RUNNING }).kind === 'retry') {
    attempts += 1;
    assert.ok(attempts < 10_000, 'the poll must be bounded');
  }
  return attempts;
}

const USAGE_POLL_MAX_ATTEMPTS = findMaxAttempts();

test('the probed attempt budget covers at least ~1 minute at 2s', () => {
  assert.ok(USAGE_POLL_MAX_ATTEMPTS >= 30, 'budget covers at least ~1 minute at 2s');
});

const kind = (s: UsagePollStep): UsagePollStep['kind'] => s.kind;

test('transient errors retry', () => {
  assert.equal(kind(usagePollStep(1, JOB, { error: new TypeError('Failed to fetch') })), 'retry');
  assert.equal(kind(usagePollStep(1, JOB, { error: new ApiError('boom', 502) })), 'retry');
  assert.equal(kind(usagePollStep(1, JOB, { error: new ApiError('slow', 429) })), 'retry');
  assert.equal(kind(usagePollStep(1, JOB, { error: new ApiError('slow', 408) })), 'retry');
});

test('non-retryable errors stop at once', () => {
  const expired = usagePollStep(1, JOB, { error: new ApiError('Unauthorized', 401) });
  assert.deepEqual(expired, { kind: 'fail', error: 'The session expired. Sign in again.' });
  assert.equal(
    kind(usagePollStep(1, JOB, { error: new ApiError('Forbidden', 403, 'admin_session_required', 'sign in as an admin') })),
    'fail',
  );
  assert.deepEqual(usagePollStep(1, JOB, { error: new ApiError('Bad bucket', 400, 'invalid_bucket', 'Bad bucket') }), { kind: 'fail', error: 'Bad bucket.' });
});

test('the attempt budget bounds both an active run and transient errors', () => {
  assert.equal(kind(usagePollStep(USAGE_POLL_MAX_ATTEMPTS - 1, JOB, { result: RUNNING })), 'retry');
  assert.equal(kind(usagePollStep(USAGE_POLL_MAX_ATTEMPTS, JOB, { result: RUNNING })), 'fail');
  assert.equal(kind(usagePollStep(USAGE_POLL_MAX_ATTEMPTS, JOB, { error: new ApiError('boom', 503) })), 'fail');
  // ...but an end on the last attempt still wins
  assert.equal(kind(usagePollStep(USAGE_POLL_MAX_ATTEMPTS, JOB, { result: DONE })), 'done');
});
