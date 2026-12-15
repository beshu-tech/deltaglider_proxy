// Pure words and rules of the two one-off jobs that the Jobs page starts: Heal Metadata and Re-Encrypt of several buckets.
import type { ReencryptTransition } from '../bucketEncryption';
import { REENCRYPT_CHANGE } from '../reencryptWords';
import { reencryptWhileText } from './bucketJobsView';
import { fieldSentence } from './usersView';

const plural = (n: number, one: string, many = `${one}s`) => `${n} ${n === 1 ? one : many}`;

export const HEAL_EXPLAIN =
  'Objects that were written to the backend without the proxy carry none of its metadata, so the proxy cannot show their checksum or verify them. A delta reference that was copied without its metadata, or that records no size, breaks the downloads of the files stored as deltas against it. A background job finds both kinds, reads each one once to compute its hashes, and writes only the metadata. The bytes are not uploaded again, and objects with complete metadata are skipped';
export const HEAL_REFERENCE_NOTE =
  'A reference whose bytes do not match the checksum that it records stays as it is and is listed as a failure. The job also converts a delta that an old toolchain wrote, which names its reference only as dg-ref-key, to the current name dg-ref-path';
export const HEAL_WHILE = 'Reads keep working. Uploads and deletes get a temporary 503 while a bucket is processed, and S3 clients retry them';
export const HEAL_REFRESH_TITLE = 'Show Healed Objects as Modified Now';
export const HEAL_REFRESH_NOTE = 'Off keeps each object’s Last-Modified time, so sync tools and replication do not copy them again';

export const REENCRYPT_PICK_EXPLAIN =
  'A background job rewrites each object that is not stored under the current setting of its bucket: the encryption of the bucket itself, or of its backend. A plaintext object gets encrypted, and an object under an older key gets re-encrypted with the current key. In a bucket whose encryption is off but that can still read an older key, an encrypted object gets decrypted. Objects that already match are skipped, and the job goes on after a restart';

/** Writes during a re-encrypt of buckets picked by hand: the job may decrypt, and a decrypt can hold the write gate. */
export const REENCRYPT_PICK_WHILE =
  'Reads keep working. On a backend without atomic writes, uploads and deletes get a temporary 503 while a decrypt runs, and S3 clients retry them. Rewritten objects keep their content and their Last-Modified time, so sync tools do not download them again';

/** The bucket lists that the search can narrow: what an empty result says. */
export function emptyListText(total: number, job: 'heal' | 'reencrypt'): string {
  if (total > 0) return 'No bucket matches the search';
  return job === 'heal' ? 'No buckets' : 'No bucket has objects that the job can change';
}

/** The note under the list of a re-encrypt: how many buckets the job has nothing to change in. */
export function skippedText(skipped: number): string | null {
  if (skipped === 0) return null;
  return `${plural(skipped, 'bucket')} ${skipped === 1 ? 'is' : 'are'} not listed: the job has nothing to change ${skipped === 1 ? 'there' : 'in them'} (plaintext with no older key, or a native mode)`;
}

/** The toast after a start. */
export function startedText(job: 'heal' | 'reencrypt', buckets: readonly string[]): string {
  return `${job === 'heal' ? 'Metadata heal' : 'Re-encryption'} started for ${buckets.join(', ')}`;
}

/** The label of the dialog's action: it names the number of buckets, so the press is never blind. */
export function actionLabel(job: 'heal' | 'reencrypt', count: number): string {
  const verb = job === 'heal' ? 'Heal Metadata' : 'Re-Encrypt';
  return count === 0 ? verb : `${verb} (${plural(count, 'Bucket')})`;
}

/** One refused bucket as a sentence ("releases: bucket not found"). */
export function refusalLine(e: { bucket: string; error: string }): string {
  return `${e.bucket}: ${fieldSentence(e.error)}`;
}

export const PROPOSAL_TITLE: Record<ReencryptTransition, string> = {
  encrypt: 'Encrypt Existing Objects?',
  rotate: 'Re-Encrypt Existing Objects With the New Key?',
  decrypt: 'Decrypt Existing Objects?',
};

/** What the offer after an encryption change says: the change, and what the background job does. */
export function proposalExplain(transition: ReencryptTransition, backendName?: string): string {
  const after = backendName ? ` (after the change on ${backendName})` : '';
  return `${REENCRYPT_CHANGE[transition]}. A background job rewrites every object whose stored state does not match the current setting of its bucket${after}. Objects that match are skipped, and the job goes on after a restart`;
}

/** Writes during the job of the offer: only a decrypt can hold the write gate. */
export function proposalWhile(transition: ReencryptTransition): string {
  return reencryptWhileText(transition);
}
