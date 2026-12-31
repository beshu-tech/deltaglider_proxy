import { ApiError, isNotFoundError } from './errorHandling';
import { firstKeyFrom, headObject } from './s3client';
import type { S3Object } from './types';

const isDenied = (e: unknown) => (e instanceof ApiError ? e.status === 403 : (e as { $metadata?: { httpStatusCode?: number } })?.$metadata?.httpStatusCode === 403);

/**
 * True when the object is there; any other failure throws. For an account that may list the name,
 * a listing answers 200 for a missing object, where a HEAD answers a 404 that the console logs.
 * Any other account (`canList` false) gets an empty listing for a name that exists, so the HEAD
 * decides, as does a refused listing. A refused HEAD throws.
 */
export async function objectExists(key: string, bucket: string, canList: boolean): Promise<boolean> {
  if (canList) {
    try {
      return (await firstKeyFrom(bucket, key)) === key;
    } catch (e) {
      if (!isDenied(e)) throw e;
    }
  }
  try {
    await headObject(key, bucket);
    return true;
  } catch (e) {
    if (isNotFoundError(e)) return false;
    throw e;
  }
}

/** What a name check learns: taken, free, or unknown (the account may not look: the write decides). */
export type NameState = 'taken' | 'free' | 'unknown';

/**
 * `objectExists`, but a refusal is "unknown", not an error: an account that may only write cannot look.
 * An account that may neither list nor read the name gets only a 403 (a red line in the console): no request.
 */
export async function nameState(key: string, bucket: string, canList: boolean, canRead: boolean): Promise<NameState> {
  if (!canList && !canRead) return 'unknown';
  try {
    return (await objectExists(key, bucket, canList)) ? 'taken' : 'free';
  } catch (e) {
    if (isDenied(e)) return 'unknown';
    throw e;
  }
}

/** Check each key, at most `limit` at a time. */
export async function nameStates(keys: string[], bucket: string, canList: (key: string) => boolean, canRead: (key: string) => boolean, limit = 4): Promise<Map<string, NameState>> {
  const states = new Map<string, NameState>();
  let next = 0;
  const worker = async () => {
    while (next < keys.length) {
      const key = keys[next++];
      states.set(key, await nameState(key, bucket, canList(key), canRead(key)));
    }
  };
  await Promise.all(Array.from({ length: Math.min(limit, keys.length) }, worker));
  return states;
}

/** What a HEAD of an object answers. */
export type ObjectHead = Awaited<ReturnType<typeof headObject>>;

/**
 * The HEAD of the object that a details view opens, or null when it is not there. A deep link has no
 * listing row (no modified time): its name is looked up by a listing first (`objectExists`), so a name
 * that is gone sends no HEAD whose 404 the console logs. A row of the listing is read by one HEAD.
 */
export async function headOpened(object: Pick<S3Object, 'key' | 'lastModified'>, bucket: string, canList: boolean, signal?: AbortSignal): Promise<ObjectHead | null> {
  if (!object.lastModified && !(await objectExists(object.key, bucket, canList))) return null;
  try {
    // A person waits for the pane: one attempt, so a refusal shows at once (the SDK retries a 503 for about 12 s).
    return await headObject(object.key, bucket, signal, true);
  } catch (e) {
    if (isNotFoundError(e)) return null;
    throw e;
  }
}
