import { ApiError } from './errorHandling';
import type { WhoamiResponse } from './adminApi';
import { knowsNoAccess } from './permissions';
import { getBucket, setBucket } from './s3client';

/** What a direct request to a bucket that the bucket list does not show tells. */
export type BucketAvailability = 'checking' | 'reachable' | 'missing' | 'unavailable';

/** Pure: "missing" only for an answer that says so (404, 403); a 5xx or no answer means the backend is down, never "gone". */
export function classifyBucketProbe(err: unknown): Exclude<BucketAvailability, 'checking' | 'reachable'> {
  const status = err instanceof ApiError ? err.status : (err as { $metadata?: { httpStatusCode?: number } })?.$metadata?.httpStatusCode;
  if (status === 404 || status === 403) return 'missing';
  return 'unavailable';
}

/** Pure: the remembered bucket is forgotten when the URL names none and the list lacks it (a missing bucket that an old link opened). */
export function forgetsRememberedBucket(urlBucket: string, listed: readonly string[], remembered: string): boolean {
  return !urlBucket && listed.length > 0 && remembered !== '' && !listed.includes(remembered);
}

/** Pure: the bucket a bare URL opens: the one used last when it is listed and answers, else the first that answers, else the first. */
export function defaultBucket<B extends { name: string; unavailable?: string | boolean }>(buckets: readonly B[], last: string): B | undefined {
  return buckets.find((b) => b.name === last && !b.unavailable) ?? buckets.find((b) => !b.unavailable) ?? buckets[0];
}

/** The remembered bucket is only a hint: an account whose rules reach none of it must not list it (a 403 per page). Run when the identity is known. */
export function forgetUnseenRememberedBucket(identity: WhoamiResponse | null, urlBucket: string): void {
  if (!urlBucket && knowsNoAccess(identity, getBucket())) setBucket('');
}
