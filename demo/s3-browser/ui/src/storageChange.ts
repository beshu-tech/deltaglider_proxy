// A refused change that may move where stored objects are served: the server lists each row, the UI says it in plain words. No React.

/** One storage row that the server refused for lack of a confirmation. A client echoes `token` verbatim. */
export interface StorageChange {
  class: 'bucket' | 'backend' | 'default_route';
  subject: string;
  token: string;
  covers: string[];
  before: string;
  after: string;
  confirmed: boolean;
  /** An added backend that the router asks before kept backends (it may hide their buckets). */
  shadows?: boolean;
  /** Key ids whose objects the new config cannot read there. */
  unreadable_key_ids?: string[];
  /** The objects stay at the same storage; only the keys that read them change. */
  same_storage?: boolean;
  /** Covered buckets with a public prefix: requests with no key read the new place. */
  public_buckets?: string[];
}

/** The storage part of a refusal body. */
export interface StorageRefusal {
  storage_changes?: StorageChange[];
  /** `all@<digest>`: confirms every row of this refusal and nothing else. */
  storage_confirm_all?: string;
}

/** What the rows of a tick group do to stored objects: moved away, left without their key, or both. */
type GroupKind = 'not_served' | 'not_readable' | 'both';

function groupKind(rows: StorageChange[]): GroupKind {
  const same = rows.filter((r) => r.same_storage).length;
  if (same === 0) return 'not_served';
  return same === rows.length ? 'not_readable' : 'both';
}

const TITLES: Record<GroupKind, string> = {
  not_served: 'Stored Objects Not Served',
  not_readable: 'Stored Objects Not Readable',
  both: 'Stored Objects Not Served or Not Readable',
};

const NOTES: Record<GroupKind, string> = {
  not_served: 'Nothing is deleted: the objects stay where they are, and the proxy does not serve them from the new place',
  not_readable: 'Nothing is deleted: the objects stay where they are, but the new settings have no key to read them',
  both: 'Nothing is deleted: the objects stay where they are. The proxy does not serve them from the new place, or has no key to read them',
};

/** The title of the tick group of `rows`. */
export function storageGroupTitle(rows: StorageChange[]): string {
  return TITLES[groupKind(rows)];
}

/** What happens to stored objects, as one sentence with no final period. */
export function storageGroupNote(rows: StorageChange[]): string {
  return NOTES[groupKind(rows)];
}

/** The caption of the tick group of `rows`. */
export function storageGroupCaption(rows: StorageChange[]): string {
  return `Tick every change to apply. ${storageGroupNote(rows)}`;
}

/** How many covered items a row shows before "n more". */
const COVERS_SHOWN = 20;

/** What a row covers, at most 20 items, then "and n more". */
export function coversText(c: StorageChange): string {
  const shown = c.covers.slice(0, COVERS_SHOWN);
  const more = c.covers.length - shown.length;
  return more > 0 ? `${shown.join(', ')} and ${more} more` : shown.join(', ');
}

/** `key id 'a'` or `key ids 'a', 'b'`; empty for none. */
function keyIdsText(ids: string[] | undefined): string {
  const quoted = (ids ?? []).map((i) => `'${i}'`);
  if (quoted.length === 0) return '';
  return quoted.length === 1 ? `key id ${quoted[0]}` : `key ids ${quoted.join(', ')}`;
}

/** One row as a sentence with a final period. */
export function storageChangeSentence(c: StorageChange): string {
  return `${rowSentence(c)}${publicSentence(c.public_buckets ?? [])}`;
}

/** The sentence for the public buckets of a row; empty for none. */
function publicSentence(buckets: string[]): string {
  const list = buckets.map((b) => `bucket '${b}'`);
  if (list.length === 0) return '';
  return list.length === 1
    ? ` ${cap(list[0])} has a public prefix, so requests with no key then read the objects at the new place.`
    : ` ${cap(list.join(', '))} have public prefixes, so requests with no key then read the objects at the new place.`;
}

function rowSentence(c: StorageChange): string {
  const covers = c.covers.length > 0 ? ` It covers ${coversText(c)}.` : '';
  const ids = keyIdsText(c.unreadable_key_ids);
  if (c.class === 'bucket' && c.same_storage) {
    return `${cap(c.subject)} now maps to ${c.after}. Before: ${c.before}. Its objects stay where they are, but the new mapping has no key for ${ids}, so objects written under it are not readable until the bucket maps back. Nothing is deleted. To keep them readable, keep the old key as the bucket's legacy_key.${covers}`;
  }
  if (c.class === 'bucket') {
    const keys = ids ? ` The new mapping has no key for ${ids}.` : '';
    return `${cap(c.subject)} now maps to ${c.after}. Before: ${c.before}. Objects it holds elsewhere are not served until it maps there again.${keys}${covers}`;
  }
  if (c.class === 'backend' && c.shadows) {
    return `${cap(c.subject)} ${c.after}. Before: ${c.before}. The router asks it before the kept backends that sort after it, so an unrouted bucket that also lives on one of them is served from it, and the objects there are not served.${covers}`;
  }
  if (c.class === 'backend') {
    const keys = ids ? ` ${cap(ids)} leaves this backend: objects written under it are not readable until the key comes back. Keep a copy of it, or keep it as the backend's legacy_key.` : '';
    return `${cap(c.subject)} ${c.after}. Before: ${c.before}. Buckets that live there may hold objects, and the proxy does not serve them until it points back.${keys}${covers}`;
  }
  if (c.same_storage) {
    return `The default backend changes from ${c.before} to ${c.after}. Both point to the same place, but ${c.after} has no key for ${ids}, so objects written under it in buckets with no route are not readable until the default goes back. Nothing is deleted. To keep them readable, keep the old key as the backend's legacy_key.${covers}`;
  }
  const keys = ids ? ` The new default has no key for ${ids}.` : '';
  return `The default backend changes from ${c.before} to ${c.after}. Buckets with no route that live on ${c.before} may be served from another backend.${keys}${covers}`;
}

function cap(s: string): string {
  return s.charAt(0).toUpperCase() + s.slice(1);
}

/** The rows as plain text, for a surface with no confirm control. */
export function storageText(list: StorageChange[]): string {
  // A same-storage sentence already says it.
  const tail = list.every((c) => c.same_storage) ? '' : ' Nothing is deleted.';
  return `${list.map(storageChangeSentence).join(' ')}${tail}`;
}

/** The rows that a refusal body lists (none when it lists none). */
export function storageRows(body: unknown): StorageChange[] {
  const list = (body as StorageRefusal | null)?.storage_changes;
  return Array.isArray(list) ? list : [];
}

/** Pure: `raw` percent-encoded outside `[A-Za-z0-9._:-]` (the server's token rule). */
export function encodeToken(raw: string): string {
  return Array.from(new TextEncoder().encode(raw))
    .map((b) => {
      const c = String.fromCharCode(b);
      return /[A-Za-z0-9._:-]/.test(c) ? c : `%${b.toString(16).toUpperCase().padStart(2, '0')}`;
    })
    .join('');
}
