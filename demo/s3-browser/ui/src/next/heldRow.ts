// THE held row of a confirm press: the row and version the admin saw; only a refusal replaces it, and it names the change.
import { LINKED_FIELDS } from '../mergeUnits';
import { Refused } from './retryOffer';

let reads = 0;
let minter: <R, K, M extends Mark | null>(row: R, version: K, mark: M) => Held<R, K, M>;

declare const markBrand: unique symbol;
/** Where the row stood in the write lane of its row when it was read (`queries/rowWrites.ts`): its write follows the writes of this page after that point. */
export type Mark = { readonly [markBrand]: true };

/** The version of an IAM row as a dialog read it: the tag it sends, and the lane mark taken at that read. */
export class RowRead {
  constructor(
    readonly tag: string,
    readonly mark: Mark,
  ) {}
  /** The same read: the same stored version and the same mark. A newer read of the same version is another base. */
  sameVersion(other: unknown): boolean {
    return other instanceof RowRead && other.tag === this.tag && other.mark === this.mark;
  }
  /** The same stored version; the marks may differ. */
  sameTag(other: unknown): boolean {
    return other instanceof RowRead && other.tag === this.tag;
  }
}

/** The row a confirm press acts on, with the version it sends and the lane mark of its read. Only `useHeldRow` and `holdRow` make one, so a writer that takes it never gets a row a closure kept. */
export class Held<R, K = unknown, M extends Mark | null = Mark | null> {
  // A private field makes the type nominal: a plain row is no `Held`.
  private constructor(
    private readonly held: R,
    readonly version: K,
    /** Which read this is: a tick holds for this read only. */
    readonly read: number,
    /** The place in the lane of its row at that read; none for a row with no lane (not an IAM row). */
    readonly mark: M,
  ) {}
  get row(): R {
    return this.held;
  }
  static {
    minter = <R, K, M extends Mark | null>(row: R, version: K, mark: M) => new Held<R, K, M>(row, version, ++reads, mark);
  }
}

/** A held IAM row: it always carries the lane mark of its read, so its write follows the writes of the page after that read. */
export type Laned<R, K = unknown> = Held<R, K, Mark>;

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

/** For `useHeldRow` and `holdRow` only (guard `rowWrites.guard.test.ts`). */
export function mintHeld<R, K>(row: R, version: K): Held<R, K, null>;
export function mintHeld<R, K, M extends Mark | null>(row: R, version: K, mark: M): Held<R, K, M>;
export function mintHeld<R, K>(row: R, version: K, mark: Mark | null = null): Held<R, K> {
  return minter(row, version, mark);
}
