/**
 * Pure decision for the folder-size ("Compute Size") poll in
 * `useComputeSize.ts`: after each read of the folder's usage, continue,
 * finish, or stop with an error. React-free, so a unit test checks the table
 * (src/__tests__/usagePoll.test.ts).
 */
import { ApiError, isSessionExpired } from './errorHandling';
import { plainError } from './plainError';
import type { PrefixUsage } from './adminApi';
import { scanRunEnd } from './scanQueue';

/** Delay between the end of one poll and the start of the next. */
export const USAGE_POLL_INTERVAL_MS = 2000;
/** Stop following after this many polls (~5 minutes at the interval above). */
const USAGE_POLL_MAX_ATTEMPTS = 150;

export type UsagePollStep = { kind: 'done' } | { kind: 'retry' } | { kind: 'fail'; error: string };

/**
 * `attempt` is 1-based (the poll that just finished); `jobId` is the scan run
 * that the click started or joined. The run's end decides: completed is done,
 * any other end stops with its note. A transient error (network, 5xx, 408,
 * 429) retries until the attempt budget runs out; an expired session, any
 * other 4xx, or an answer without usage (no admin session, no jobs database)
 * stops at once, because polling again cannot succeed.
 */
export function usagePollStep(
  attempt: number,
  jobId: number,
  outcome: { result: PrefixUsage | null } | { error: unknown },
): UsagePollStep {
  if ('error' in outcome) {
    const err = outcome.error;
    if (isSessionExpired(err)) return { kind: 'fail', error: 'The session expired. Sign in again.' };
    if (err instanceof ApiError && err.status >= 400 && err.status < 500 && err.status !== 408 && err.status !== 429) {
      return { kind: 'fail', error: plainError(err, 'The size cannot be computed.').text };
    }
  } else {
    if (!outcome.result) return { kind: 'fail', error: 'Folder sizes are not available on this server.' };
    const run = outcome.result.last_run;
    if (run && run.job_id === jobId) {
      const end = scanRunEnd(run);
      if (end === null) return { kind: 'done' };
      if (end !== undefined) return { kind: 'fail', error: `The size scan stopped: ${end}` };
    }
  }
  if (attempt >= USAGE_POLL_MAX_ATTEMPTS) {
    return { kind: 'fail', error: 'The size scan still runs. Open the folder again later to see its size.' };
  }
  return { kind: 'retry' };
}
