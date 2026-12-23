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
  return bucket ? `The bucket ${bucket[1]} does not exist` : raw;
}

/**
 * The reason of a bulk job that failed for some objects, from the first recorded
 * failure ("AccessDenied: dana may not delete releases/a" = no permission), or
 * null when the job recorded none. One sentence, as an upload gives it.
 */
export function bulkFailureSentence(failures: ReadonlyArray<{ error: string }> | undefined): string | null {
  const first = failures?.[0]?.error;
  if (!first) return null;
  const denied = /^AccessDenied\b/.test(first);
  const err = denied ? new ApiError(first, 403, 'AccessDenied', first) : first;
  return plainError(err, 'The proxy refused it').text;
}
