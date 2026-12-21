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
