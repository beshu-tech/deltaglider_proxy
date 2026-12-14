// The words of a re-encrypt for both interfaces (classic ReencryptProposalModal, new ReencryptDialog): one source, no drift.
import type { ReencryptTransition } from './bucketEncryption';

/** What the setting change does to new writes and to stored objects, per transition. */
export const REENCRYPT_CHANGE: Record<ReencryptTransition, string> = {
  encrypt: 'New writes are encrypted. Objects stored before stay plaintext on disk until the job rewrites them',
  rotate: 'New writes use the current key. Objects stored before stay encrypted under the older key until the job rewrites them',
  decrypt: 'New writes are stored as plaintext. Objects stored before stay encrypted on disk until the job rewrites them, and they can be read only while the legacy key shim is configured',
};
