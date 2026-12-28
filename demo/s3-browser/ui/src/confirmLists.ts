// THE rule of a refusal that a confirmation lifts: storage rows (with their digest), encryption downgrades or more access without a key. No React.
import { downgradeText, type EncryptionDowngrade } from './encryptionDowngrade';
import { openAccessOf, openAccessSentence, type OpenAccessChange } from './openAccess';
import { storageRows, storageText, type StorageChange, type StorageRefusal } from './storageChange';

/** A refusal body that may list both kinds. */
export type ConfirmableBody = StorageRefusal & { encryption_downgrades?: EncryptionDowngrade[]; open_access?: OpenAccessChange };

/** What a confirmation must cover: every row (confirmed by `all`) and every downgrade. */
export interface ConfirmLists {
  rows: StorageChange[];
  /** `all@<digest>` of the rows; undefined when there is no row. */
  all: string | undefined;
  downgrades: EncryptionDowngrade[];
  /** The change to requests with no key; null when the refusal names none. */
  openAccess: OpenAccessChange | null;
}

/** The lists of a refusal body; null when it lists nothing a confirmation lifts (rows without a digest count as none). */
export function confirmListsOf(body: unknown): ConfirmLists | null {
  const b = body as ConfirmableBody | null;
  const rows = storageRows(b);
  const all = b?.storage_confirm_all;
  const downgrades = Array.isArray(b?.encryption_downgrades) ? b.encryption_downgrades : [];
  const openAccess = openAccessOf(b);
  if (rows.length > 0 && !all) return null;
  if (rows.length === 0 && downgrades.length === 0 && !openAccess) return null;
  return { rows, all: rows.length > 0 ? all : undefined, downgrades, openAccess };
}

/** The lists as plain sentences. */
export function confirmListsText(lists: ConfirmLists): string {
  return [lists.openAccess ? `${openAccessSentence(lists.openAccess)}.` : '', lists.downgrades.length > 0 ? downgradeText(lists.downgrades, lists.rows) : '', lists.rows.length > 0 ? storageText(lists.rows) : ''].filter(Boolean).join(' ');
}
