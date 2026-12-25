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
}

/** The storage part of a refusal body. */
export interface StorageRefusal {
  storage_changes?: StorageChange[];
  /** `all@<digest>`: confirms every row of this refusal and nothing else. */
  storage_confirm_all?: string;
}

/** The title of the tick group. */
export const NOT_SERVED_TITLE = 'Stored Objects Not Served';

/** The caption of the tick group. */
export const NOT_SERVED_CAPTION = 'Tick every change to apply. Nothing is deleted: the objects stay where they are, and the proxy does not serve them from the new place';

/** How many covered items a row shows before "n more". */
const COVERS_SHOWN = 20;

/** What a row covers, at most 20 items, then "and n more". */
export function coversText(c: StorageChange): string {
  const shown = c.covers.slice(0, COVERS_SHOWN);
  const more = c.covers.length - shown.length;
  return more > 0 ? `${shown.join(', ')} and ${more} more` : shown.join(', ');
}

/** One row as a sentence with a final period. */
export function storageChangeSentence(c: StorageChange): string {
  const covers = c.covers.length > 0 ? ` It covers ${coversText(c)}.` : '';
  if (c.class === 'bucket') {
    return `${cap(c.subject)} now maps to ${c.after} (before: ${c.before}). Objects it holds elsewhere are not served until it maps there again.${covers}`;
  }
  if (c.class === 'backend' && c.shadows) {
    return `${cap(c.subject)} ${c.after} (before: ${c.before}). The router asks it before the kept backends that sort after it, so an unrouted bucket that also lives on one of them is served from it, and the objects there are not served.${covers}`;
  }
  if (c.class === 'backend') {
    return `${cap(c.subject)} ${c.after} (before: ${c.before}). Buckets that live there may hold objects, and the proxy does not serve them until it points back.${covers}`;
  }
  return `The default backend changes from ${c.before} to ${c.after}. Buckets with no route that live on ${c.before} may be served from another backend.${covers}`;
}

function cap(s: string): string {
  return s.charAt(0).toUpperCase() + s.slice(1);
}

/** The rows as plain text, for a surface with no confirm control. */
export function storageText(list: StorageChange[]): string {
  return `${list.map(storageChangeSentence).join(' ')} Nothing is deleted.`;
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
