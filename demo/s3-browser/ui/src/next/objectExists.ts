import { ApiError } from '../errorHandling';
import { headObject } from '../s3client';

/** True when the object is there; false on 404; any other failure throws. */
export async function objectExists(key: string, bucket: string): Promise<boolean> {
  try {
    await headObject(key, bucket);
    return true;
  } catch (e) {
    if (e instanceof ApiError ? e.status === 404 : (e as { $metadata?: { httpStatusCode?: number } })?.$metadata?.httpStatusCode === 404) return false;
    throw e;
  }
}
