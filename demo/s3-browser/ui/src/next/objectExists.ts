import { firstKeyFrom } from '../s3client';

/** True when the object is there; any failure throws. A listing answers 200 for a missing object, where a HEAD answers a 404 that the console logs as an error. */
export async function objectExists(key: string, bucket: string): Promise<boolean> {
  return (await firstKeyFrom(bucket, key)) === key;
}
