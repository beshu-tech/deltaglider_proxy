// THE held row of a confirm press: the row and version the admin saw; only a refusal replaces it, and it names the change.
import { LINKED_FIELDS } from '../mergeUnits';
import { Refused } from './retryOffer';

let reads = 0;
let minter: <R, K>(row: R, version: K) => Held<R, K>;

/** The row a confirm press acts on, with the version it sends. Only `useHeldRow` makes one, so a writer that takes it never gets a row a closure kept. */
export class Held<R, K = unknown> {
  // A private field makes the type nominal: a plain row is no `Held`.
  private constructor(
    private readonly held: R,
    readonly version: K,
    /** Which read this is: a tick holds for this read only. */
    readonly read: number,
  ) {}
  get row(): R {
    return this.held;
  }
  static {
    minter = <R, K>(row: R, version: K) => new Held<R, K>(row, version, ++reads);
  }
}

/** One field that another admin changed: its path (a header is `headers\0name`) and its label. */
export interface Change {
  path: string;
  label: string;
}

/** The refusal of a held press: the stored row and its version (null: gone), what changed, and the line that names it. */
export class RowStale<R = unknown, K = unknown> extends Refused {
  constructor(
    message: string,
    readonly fresh: { row: R; version: K } | null,
    readonly changed: readonly Change[] = [],
  ) {
    super(message);
  }
}

/** The changes that `LINKED_FIELDS` ties to a field the press writes (`links`): each asks a tick. */
export function linkedChanges(links: readonly string[], changed: readonly Change[]): Change[] {
  const other = new Set<string>();
  for (const [one, two] of LINKED_FIELDS) {
    if (links.some((l) => one.includes(l))) two.forEach((f) => other.add(f));
    if (links.some((l) => two.includes(l))) one.forEach((f) => other.add(f));
  }
  for (const l of links) other.delete(l);
  return changed.filter((c) => other.has(c.path.split('\u0000')[0]));
}

/** For `useHeldRow` only (guard `heldRow.guard.test.ts`). */
export const mintHeld = <R, K>(row: R, version: K): Held<R, K> => minter(row, version);
