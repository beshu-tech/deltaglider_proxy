import { ApiError } from './errorHandling';

/** What a direct request to a bucket that the bucket list does not show tells. */
export type BucketAvailability = 'checking' | 'reachable' | 'missing' | 'unavailable';

/** Pure: "missing" only for an answer that says so (404, 403); a 5xx or no answer means the backend is down, never "gone". */
export function classifyBucketProbe(err: unknown): Exclude<BucketAvailability, 'checking' | 'reachable'> {
  const status = err instanceof ApiError ? err.status : (err as { $metadata?: { httpStatusCode?: number } })?.$metadata?.httpStatusCode;
  if (status === 404 || status === 403) return 'missing';
  return 'unavailable';
}
