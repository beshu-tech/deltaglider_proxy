// A refused change that turns encryption off: the server lists each subject, the UI says it in plain words. No React.
import { storageGroupTitle, storageRows, storageText, type StorageChange } from './storageChange';
import { openAccessOf, openAccessSentence, type OpenAccessChange } from './openAccess';

/** One downgrade that the server refused for lack of a confirmation. `subject` is the token that the confirm header carries. */
export interface EncryptionDowngrade {
  subject: string;
  /** The subject as the header carries it (percent-encoded). */
  token?: string;
  kind: 'bucket' | 'backend' | 'default_route';
  name?: string;
  before: string;
  /** A storage row of the same change covers the subject: its old objects are not called kept. */
  served_elsewhere?: boolean;
}

/** What turns off, as one sentence with a final period. */
export function downgradeSentence(d: EncryptionDowngrade): string {
  if (d.kind === 'bucket') return `New objects in bucket ${d.name ?? d.subject} will be stored without encryption.`;
  if (d.kind === 'backend') return `New objects in every bucket on backend ${d.name ?? d.subject} that has no encryption of its own will be stored without encryption.`;
  return 'New objects in every bucket that no setting names will be stored without encryption.';
}

const KEEP = 'Objects that are stored now keep their encryption.';
/** The sentence about stored objects: "keep" only when no storage row covers a listed subject; `storage` is required so the hint names the same title as the tick dialog. */
export function keepText(list: EncryptionDowngrade[], storage: StorageChange[]): string {
  return list.some((d) => d.served_elsewhere) ? `Objects that are stored now may not be readable after this change: see ${storageGroupTitle(storage)}.` : KEEP;
}

/** The refusal as plain text, for a surface with no confirm control. */
export function downgradeText(list: EncryptionDowngrade[], storage: StorageChange[]): string {
  return [...list.map(downgradeSentence), keepText(list, storage)].filter(Boolean).join(' ');
}

/** A refusal body whose text is the plain sentences when the server listed rows: the raw text names a header and a CLI flag. */
export function withPlainDowngrades<T extends { error?: string; encryption_downgrades?: EncryptionDowngrade[]; storage_changes?: StorageChange[]; open_access?: OpenAccessChange }>(body: T): T {
  const list = Array.isArray(body.encryption_downgrades) ? body.encryption_downgrades : [];
  const rows = storageRows(body);
  const open = openAccessOf(body);
  if (list.length === 0 && rows.length === 0 && !open) return body;
  const text = [open ? `${openAccessSentence(open)}.` : '', list.length > 0 ? downgradeText(list, rows) : '', rows.length > 0 ? storageText(rows) : ''].filter(Boolean).join(' ');
  return { ...body, error: text };
}
