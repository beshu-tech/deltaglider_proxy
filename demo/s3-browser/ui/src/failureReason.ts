import { ApiError } from './errorHandling';
import { plainError } from './plainError';

/**
 * THE words of a recorded job failure (R10-10). The worker stores the raw
 * text of the storage layer ("list failed: Storage error: Bucket not found:
 * nope-src"); every list of failures and every run reason shows this
 * sentence instead. Pure: no React, no fetch.
 */
export function failureReason(raw: string): string {
  const bucket = /Bucket not found: (\S+)/.exec(raw);
  if (bucket) return `The bucket ${bucket[1]} does not exist`;
  return plainChain(raw);
}

/** The library chain of a throttled backend ("Storage error: Backend throttled: head_object throttled (status=503): service error"). */
const BUSY_CHAIN = /(?:Storage error: )?Backend throttled(?:: \w+ throttled \(status=\d+\)(?:: \w+(?: \w+)*)?)?/g;
/** The chain of a backend that did not answer ("Backend unavailable (timed out or unreachable): backend 'b': list_buckets on bucket '': dispatch failure"). */
const SILENT_CHAIN = /(?:Storage error: )?Backend unavailable \(timed out or unreachable\):[^()]*?(?=\s*(?:\(|—|$))/g;
const BUSY_WORDS = 'the backend was busy';
const SILENT_WORDS = 'the backend did not answer';

/** Pure: why a failure happened when its text names a backend that was busy or did not answer; else null. */
export function failureCause(raw: string): 'busy' | 'silent' | null {
  if (/Backend throttled|throttled \(status=\d+\)/.test(raw)) return 'busy';
  if (/Backend unavailable \(timed out or unreachable\)|dispatch failure/.test(raw)) return 'silent';
  return null;
}

/**
 * THE choke point that turns the library chain of a recorded failure into its plain cause
 * ("... Backend throttled: head_object throttled (status=503): service error (the backend did not answer in 5 tries)"
 * becomes "... the backend was busy and did not answer in 5 tries"). The job row and the proxy log keep the chain.
 */
function plainChain(raw: string): string {
  const text = raw
    .replace(/^rewrite_failed: /, '')
    .replace(BUSY_CHAIN, BUSY_WORDS)
    .replace(SILENT_CHAIN, SILENT_WORDS)
    .replace(/\bdispatch failure\b/g, SILENT_WORDS);
  return text
    .replace(new RegExp(`${BUSY_WORDS} \\(the backend did not answer in (\\d+) tries\\)`), `${BUSY_WORDS} and did not answer in $1 tries`)
    .replace(new RegExp(`${SILENT_WORDS} \\(the backend did not answer in (\\d+) tries\\)`), `${SILENT_WORDS} in $1 tries`);
}

/** A recorded failure as a line of a failure list: `failureReason` with a capital and a final period. */
export function failureLine(raw: string): string {
  const text = failureReason(raw).trim();
  const first = text.charAt(0).toUpperCase() + text.slice(1);
  return /[.!?]$/.test(first) ? first : `${first}.`;
}

/**
 * The reason of a bulk job that failed for some objects, from the first recorded
 * failure ("AccessDenied: dana may not delete releases/a" = no permission), or
 * null when the job recorded none. One sentence, as an upload gives it.
 */
export function bulkFailureSentence(failures: ReadonlyArray<{ error: string }> | undefined): string | null {
  const first = failures?.[0]?.error;
  return first ? objectFailureSentence(first) : null;
}

/** One recorded failure of one object as a plain sentence ("You do not have permission to do this. …"). */
export function objectFailureSentence(error: string): string {
  const denied = /^AccessDenied\b/.test(error);
  const err = denied ? new ApiError(error, 403, 'AccessDenied', error) : error;
  return plainError(err, 'The proxy refused it').text;
}
