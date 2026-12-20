import { ApiError, isNotFoundError } from '../errorHandling';
import { firstKeyFrom, headObject } from '../s3client';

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
