// Pure rules and words of the encryption changes of a backend and of a bucket on the new interface (the dialogs and the status rows).
import type { BackendCapabilityVerdict, BackendEncryptionMode, BackendEncryptionSummary, ConfirmHeaders, ConversionPreview, ConversionWithoutJob, EffectiveEncryption, SectionApplyResponse } from '../adminApi';
import { atomicWrites, needsAtomicWrites } from '../atomicWrites';
import { aesKeyPatch, type EncryptionPatch } from '../backendEncryptionPayload';
import {
  choiceBlocked,
  currentChoice,
  inheritLabel,
  isAesKeyHex,
  isValidKeyId,
  keyTailMatches,
  offeredChoices,
  type BucketEncryptionChange,
  type BucketEncryptionChoice,
} from '../bucketEncryption';
import { conversionCountText, conversionPhrase, noJobText, offersPurge, sentence, versionedWarnings, withoutVersionedNotes, type ConversionRowState } from '../conversionView';
import { fieldSentence } from './usersView';

/** The legacy slot holds an older key: the server refuses a change of the key or the mode (section_level.rs). */
export const KEY_SLOT_REASON = 'The legacy key slot still holds an older key. Clear the legacy key before you change the key or the mode';

/** The proxy writes a key into the config file in plain text; an env variable keeps it out. */
export function keyFileNote(envVar: string): string {
  return `When you apply, the proxy writes this key in plain text into the config file. A new config file is readable only by its owner; a rewritten file keeps the owner and group permissions of the old one. To keep the key out of the file, set it in the environment variable ${envVar} instead`;
}

export const KEY_LOSS_TITLE = 'If you lose this key, the encrypted objects are unrecoverable';
export const KEY_LOSS_NOTE =
  'Store the key in a password manager or a secrets vault before you apply. The full backup (the Backup card on the System page) includes the key while it is in the config file, but not a key that an environment variable supplies, and a backup on the same host is lost with the host';

// --- Backend ---

export interface BackendChoice {
  value: BackendEncryptionMode;
  label: string;
  subtitle: string;
  /** Why it cannot be chosen now; null = it can. */
  blocked: string | null;
}

/** The storage encrypts new writes only on an S3 backend; the server refuses it on a local filesystem. */
const NEEDS_S3_REASON = 'Only an S3 backend can use this. A local filesystem backend cannot';

const BACKEND_MODE_TEXT: Record<BackendEncryptionMode, { label: string; subtitle: string }> = {
  none: { label: 'No Encryption', subtitle: 'New writes are stored as plaintext' },
  'aes256-gcm-proxy': { label: 'Proxy Encryption (AES-256-GCM)', subtitle: 'The proxy encrypts each object with a key that only you hold' },
  'sse-kms': { label: 'AWS KMS (SSE-KMS)', subtitle: 'S3 encrypts new writes with a KMS key' },
  'sse-s3': { label: 'S3-Managed (SSE-S3)', subtitle: 'S3 encrypts new writes with its own AES-256 keys' },
};

/** Whether the key of a backend that runs proxy encryption can be changed: not while the legacy slot holds an older key. */
export function keyChangeBlocked(current: Pick<BackendEncryptionSummary, 'mode' | 'shim_active'>): boolean {
  return current.mode === 'aes256-gcm-proxy' && current.shim_active;
}

/**
 * The four modes of a backend, each with the reason it is not offered now.
 * The mode in use is offered only when it takes more input (KMS: another key
 * id), and a rotation of the proxy key is its own action. Pure.
 */
export function backendChoices(current: BackendEncryptionSummary, backend: string, capability: BackendCapabilityVerdict | undefined, backendType?: string): BackendChoice[] {
  const atomic = atomicWrites(capability);
  const slot = keyChangeBlocked(current);
  return (['none', 'aes256-gcm-proxy', 'sse-kms', 'sse-s3'] as const).map((value) => {
    let blocked: string | null = null;
    if (slot) blocked = KEY_SLOT_REASON;
    else if (backendType === 'filesystem' && (value === 'sse-kms' || value === 'sse-s3')) blocked = NEEDS_S3_REASON;
    else if (value === current.mode && value === 'aes256-gcm-proxy') blocked = 'In use. Rotate Key changes the key';
    else if (value === current.mode && value !== 'sse-kms') blocked = 'In use';
    else if (value === 'aes256-gcm-proxy') blocked = needsAtomicWrites(backend, atomic);
    return { value, ...BACKEND_MODE_TEXT[value], blocked };
  });
}

/** The change that a backend dialog sends, from its inputs. */
export type BackendChange =
  | { kind: 'none' }
  | { kind: 'sse-s3' }
  | { kind: 'sse-kms'; kmsKeyId: string; bucketKeyEnabled: boolean }
  | { kind: 'aes'; key: string };

/** The change of the inputs of the backend dialog, or null while they are incomplete. */
export function backendChange(choice: BackendEncryptionMode | null, key: string, kmsKeyId: string, bucketKeyEnabled: boolean): BackendChange | null {
  switch (choice) {
    case 'none':
      return { kind: 'none' };
    case 'sse-s3':
      return { kind: 'sse-s3' };
    case 'sse-kms':
      return kmsKeyId.trim() ? { kind: 'sse-kms', kmsKeyId, bucketKeyEnabled } : null;
    case 'aes256-gcm-proxy':
      return key ? { kind: 'aes', key } : null;
    default:
      return null;
  }
}

/** The mode that a change sets. */
export function modeOf(change: BackendChange): BackendEncryptionMode {
  return change.kind === 'aes' ? 'aes256-gcm-proxy' : change.kind;
}

/** The wire patch of the change: a rotation names the retired key by id (aesKeyPatch). */
export function backendPatch(change: BackendChange, current: Pick<BackendEncryptionSummary, 'mode' | 'key_id'>): EncryptionPatch {
  switch (change.kind) {
    case 'none':
      return { mode: 'none' };
    case 'sse-s3':
      return { mode: 'sse-s3' };
    case 'sse-kms':
      return { mode: 'sse-kms', kms_key_id: change.kmsKeyId.trim(), bucket_key_enabled: change.bucketKeyEnabled };
    case 'aes':
      return aesKeyPatch(change.key, current);
  }
}

/** Turning a backend's encryption off confirms the downgrade for the buckets that follow it. */
export function backendConfirm(backend: string, current: Pick<BackendEncryptionSummary, 'mode'>, change: BackendChange): ConfirmHeaders | undefined {
  return change.kind === 'none' && current.mode !== 'none' ? { backendDowngrades: [backend] } : undefined;
}

/** What blocks Review in the backend dialog, or null when the inputs are complete. */
export function backendInputProblem(change: BackendChange | null, choice: BackendEncryptionMode | null, stored: boolean): string | null {
  if (!choice) return 'Choose the encryption of new writes';
  if (choice === 'sse-kms' && !(change?.kind === 'sse-kms' && change.kmsKeyId.trim())) return 'Enter the KMS key ARN or alias';
  if (choice === 'aes256-gcm-proxy' && !stored) return 'Confirm that you stored the key';
  return null;
}

/** The sentence under the change in the review: what happens to the new writes and to the old objects. */
export function backendReviewText(backend: string, change: BackendChange, current: Pick<BackendEncryptionSummary, 'mode' | 'key_id'>, hasConversion: boolean): string {
  switch (change.kind) {
    case 'none':
      return `New writes to backend ${backend} are stored as plaintext. Objects that are already encrypted stay readable while a key is configured. If you remove the key later, reading them fails instead of returning ciphertext`;
    case 'aes':
      return current.mode === 'aes256-gcm-proxy'
        ? `New writes to backend ${backend} use the new key. The current key stays as a decrypt-only legacy key, so the old objects stay readable`
        : hasConversion
          ? `New writes to backend ${backend} are encrypted with the new key`
          : `New writes to backend ${backend} are encrypted with the new key. Objects that are already stored stay as they are until a re-encrypt job rewrites them`;
    default:
      return `New writes to backend ${backend} are encrypted by S3. Objects that are already stored stay as they are until something rewrites them; re-upload them, or move them to another folder and back`;
  }
}

/** The note under the choice, before the proxy mode has a key: nothing re-encrypts the old objects by itself. */
export function appliesToNewWrites(backend: string, mode: BackendEncryptionMode): string | null {
  if (mode === 'none') return null;
  return mode === 'aes256-gcm-proxy'
    ? `Objects already stored on ${backend} are not re-encrypted. After you apply, the proxy offers a re-encrypt job that rewrites them`
    : `Objects already stored on ${backend} are not re-encrypted. Reads work for old and new objects`;
}

/** The confirmation line of the generated backend key. */
export function backendKeyConfirmText(backend: string): string {
  return `I stored this key safely. Without it, the encrypted objects on backend ${backend} are unrecoverable`;
}

// --- Bucket ---

const BUCKET_CHOICE_TITLE: Record<BucketEncryptionChoice, string> = {
  inherit: 'Inherit',
  'bucket-key': 'Encrypt With a Bucket Key',
  'sse-kms': 'SSE-KMS on This Bucket',
  'sse-s3': 'SSE-S3 on This Bucket',
  off: 'Off for This Bucket',
};

export interface BucketChoiceRow {
  value: BucketEncryptionChoice;
  label: string;
  subtitle: string;
  blocked: string | null;
}

/** The choices of a bucket with their words and the reason a blocked one is blocked (the classic rules: choiceBlocked, atomic writes). */
export function bucketChoiceRows(eff: EffectiveEncryption, capability: BackendCapabilityVerdict | undefined): BucketChoiceRow[] {
  const atomic = atomicWrites(capability);
  const current = currentChoice(eff);
  const reason = needsAtomicWrites(eff.backend, atomic);
  return offeredChoices(eff).map((value) => {
    const proxy = value === 'bucket-key' || (value === 'inherit' && eff.inherited.mode === 'aes256-gcm-proxy');
    const blocked = choiceBlocked(eff, value) ?? (atomic.kind === 'missing' && proxy && value !== current ? reason : null);
    const subtitle =
      value === 'inherit'
        ? `New writes follow backend ${eff.backend}`
        : value === 'bucket-key'
          ? `Proxy AES-256-GCM with a key that only this bucket uses. Other buckets on ${eff.backend} are not affected`
          : value === 'off'
            ? `New writes are stored as plaintext, even when ${eff.backend} encrypts. A bucket key stays as a decrypt-only legacy key`
            : `${value === 'sse-kms' ? 'SSE-KMS' : 'SSE-S3'}: the storage encrypts new writes of this bucket`;
    return { value, label: value === 'inherit' ? inheritLabel(eff) : BUCKET_CHOICE_TITLE[value], subtitle: blocked && value !== current ? blocked : subtitle, blocked: value === current ? null : blocked };
  });
}

/** The key rows of a bucket key: valid id, valid key, a generated key confirmed by its last 6 characters. */
export interface BucketKeyInput {
  source: 'generate' | 'paste';
  key: string;
  keyId: string;
  tail: string;
}

/** What is wrong with the key input, field by field (empty = complete). */
export function bucketKeyProblems(input: BucketKeyInput, usedKeyIds: readonly string[]): Partial<Record<'keyId' | 'key' | 'tail', string>> {
  const out: Partial<Record<'keyId' | 'key' | 'tail', string>> = {};
  if (!isValidKeyId(input.keyId)) out.keyId = 'Use 1 to 64 letters, digits, dots, underscores or hyphens';
  else if (usedKeyIds.includes(input.keyId)) out.keyId = `The bucket already uses key id ${input.keyId}. A new key needs a new id`;
  if (!isAesKeyHex(input.key)) out.key = input.key ? 'A key is exactly 64 hexadecimal characters (0-9, a-f)' : 'Paste the key';
  if (input.source === 'generate' && !keyTailMatches(input.key, input.tail)) out.tail = input.tail.length === 6 ? 'These are not the last 6 characters of the key' : 'Type the last 6 characters of the key';
  return out;
}

/** The change a bucket dialog sends, or null while its input is incomplete. */
export function bucketChange(choice: BucketEncryptionChoice | null, rotating: boolean, key: BucketKeyInput, usedKeyIds: readonly string[], kms: { id: string; bucketKey: boolean }): BucketEncryptionChange | null {
  if (rotating || choice === 'bucket-key') {
    return Object.keys(bucketKeyProblems(key, usedKeyIds)).length === 0 ? { kind: 'bucket-key', key: key.key, keyId: key.keyId } : null;
  }
  switch (choice) {
    case 'inherit':
      return { kind: 'inherit' };
    case 'off':
      return { kind: 'off' };
    case 'sse-kms':
      return kms.id.trim() ? { kind: 'sse-kms', kmsKeyId: kms.id.trim(), bucketKeyEnabled: kms.bucketKey } : null;
    case 'sse-s3':
      return { kind: 'sse-s3' };
    default:
      return null;
  }
}

/** The warning of a review that turns encryption off for a bucket: the one sentence, shown once. */
export function bucketDowngradeWarning(bucket: string): string {
  return `New writes to ${bucket} are stored as plaintext`;
}

/** The sentence about the bucket in the review. */
export function bucketReviewText(bucket: string, eff: EffectiveEncryption, change: BucketEncryptionChange, rotating: boolean): string | null {
  if (change.kind === 'bucket-key') return `New writes to ${bucket} are encrypted with key id ${change.keyId}${rotating || eff.mode === 'aes256-gcm-proxy' && eff.source === 'bucket' ? '. The current key stays as a decrypt-only legacy key' : ''}`;
  if (change.kind === 'inherit') return `New writes to ${bucket} follow backend ${eff.backend}`;
  if (change.kind === 'off') return bucketDowngradeWarning(bucket);
  if (change.kind === 'clear-legacy') return null;
  return `New writes to ${bucket} are encrypted by S3`;
}

/** Whether the change starts to encrypt a bucket that did not: the review then explains what happens to the objects in it. */
export function enablesEncryption(eff: EffectiveEncryption, change: BucketEncryptionChange): boolean {
  if (eff.encrypts) return false;
  if (change.kind === 'off' || change.kind === 'clear-legacy') return false;
  return change.kind !== 'inherit' || eff.inherited.encrypts;
}

// --- The review of a plan ---

/** The words of a validated plan: the conversion, its versioning notes, the warnings that remain, and the restart. */
export interface ReviewFacts {
  /** How many objects the re-encrypt job starts on; null = the change starts no conversion. */
  conversion: string | null;
  versioned: string[];
  offersPurge: boolean;
  warnings: string[];
  restart: string[] | null;
}

export function reviewFacts(plan: Pick<SectionApplyResponse, 'conversion_preview' | 'warnings' | 'requires_restart' | 'restart_reasons'>): ReviewFacts {
  const previews: ConversionPreview[] | undefined = plan.conversion_preview;
  return {
    conversion: conversionCountText(previews),
    versioned: versionedWarnings(previews),
    offersPurge: offersPurge(previews),
    // The versioning note is said once, in its own words: the server's copy names an HTTP header.
    warnings: withoutVersionedNotes(plan.warnings, previews),
    restart: plan.requires_restart ? (plan.restart_reasons?.length ? plan.restart_reasons : []) : null,
  };
}

/** The sentence that the review shows when the change starts no conversion and encrypts: only new writes change. */
export const ONLY_NEW_WRITES = 'Only new writes change. Objects already in the bucket stay as they are until the re-encrypt job rewrites them. After you apply, the proxy offers that job';

/** The toast after an apply: what was applied, the conversions that run in the background, and the ones with no job. */
export function appliedText(target: string, started: ReadonlyArray<{ bucket: string }>, withoutJob: readonly ConversionWithoutJob[] = []): string {
  const parts = [`Encryption of ${target} updated`];
  if (started.length > 0) parts.push(`Re-encrypt jobs encrypt the existing objects of ${started.map((c) => c.bucket).join(', ')} in the background`);
  parts.push(...withoutJob.map(noJobText));
  return parts.join('. ');
}

/** The refusal of a validate or an apply in the dialog's words. */
export function refusalText(error: string | undefined): string {
  return fieldSentence(error?.trim() || 'The proxy refused the change. Nothing changed');
}

// --- Status rows ---

/** One conversion row's sentence: the classic phrase as a sentence without its final period. */
export function conversionLine(state: ConversionRowState, legacyKey = false): string {
  return sentence(conversionPhrase(state, legacyKey)).replace(/[.]$/, '');
}

/** What Clear Legacy Key says before it acts: the same words as the classic confirmation. */
export function clearLegacyAsk(owner: string, keyId: string | null | undefined): string {
  return `The proxy removes the legacy key and its id from ${owner}. An object encrypted under the legacy key id ${keyId ?? '(unknown)'} cannot be read any more after this. The check found no such object, but keep a copy of the old key until you are sure, for example until the backups made before the rotation expire`;
}
