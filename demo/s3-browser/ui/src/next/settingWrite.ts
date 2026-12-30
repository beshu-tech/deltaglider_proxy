// The write model of Settings on the new interface (#214): what an answer tells the page, and a list write that loses no edit. No React.
import type { QueryClient } from '@tanstack/react-query';
import { ConfigConflictError, getSectionVersioned, SectionRead, SectionVersionMissingError, type SectionApplyResponse, type SectionName } from '../adminApi';
import { applySection, persistFailureText } from '../applySection';
import { Refused } from './retryOffer';
import { RowRead, RowStale, type Change, type Held } from './heldRow';
import { fieldSentence } from './usersView';
import { LINKED_FIELDS, MERGE_UNITS, unitOf, WHOLE_FIELDS } from '../mergeUnits';
import { inSentence } from '../utils';

/** What a write may answer: the facts of a section PUT. An IAM write answers none of them. */
export type WriteAnswer = Partial<Pick<SectionApplyResponse, 'ok' | 'error' | 'warnings' | 'requires_restart' | 'restart_reasons' | 'persist_error'>>;

const MODE_PLAIN: Record<string, string> = { none: 'no encryption', 'aes256-gcm-proxy': 'proxy encryption', 'sse-kms': 'AWS KMS', 'sse-s3': 'S3-managed encryption' };

/** The server's note of a bucket that writes in another mode (`new writes use none instead of aes256-gcm-proxy (key id 'k')`), in the words of the page, with no key id. */
function encryptionChange(text: string): string | null {
  const m = /^bucket '([^']+)': new writes use ([\w-]+)(?: \(key id '[^']*'\))? instead of ([\w-]+)(?: \(key id '[^']*'\))?\. (.*)$/s.exec(text);
  if (!m) return null;
  const [, bucket, after, before, tail] = m;
  const middle = after === before ? 'a new proxy encryption key instead of the earlier one' : `${MODE_PLAIN[after] ?? after} instead of ${MODE_PLAIN[before] ?? before}`;
  return `New writes to bucket ${bucket} use ${middle}. ${tail}`;
}

/** A server warning with the internal words of its encryption modes replaced; any other warning as the server wrote it. */
export function plainWarning(text: string): string {
  return encryptionChange(text) ?? text;
}

/**
 * A server warning as one plain sentence with no final period: it starts with a capital, and the
 * overlap warning of a rule that overlaps itself names the one rule once (a duplicated name).
 */
export function warningSentence(text: string): string {
  const same = /^replication rules '([^']+)' and '\1' both write into the storage /.exec(text);
  const plain = same
    ? `Two replication rules are both named '${same[1]}', and they write into the same storage with overlapping prefixes. Rename one and give each a distinct destination prefix`
    : plainWarning(text);
  const sentence = fieldSentence(plain);
  // A first word that is a config path (`replication.lease_ttl`) is an identifier: keep its case.
  if (/^[a-z][\w-]*[._[]/.test(sentence)) return sentence;
  return sentence.charAt(0).toUpperCase() + sentence.slice(1);
}

/** The facts of an answer that the page banner keeps, each a sentence with no final period. */
export function answerNotes(answer: WriteAnswer | void | null): string[] {
  if (!answer) return [];
  const out: string[] = [];
  const persist = persistFailureText(answer);
  if (persist) out.push(fieldSentence(persist));
  if (answer.requires_restart) {
    const reasons = answer.restart_reasons ?? [];
    out.push(`The change takes effect after a restart of the proxy${reasons.length > 0 ? `: ${reasons.join('; ')}` : ''}`);
  }
  for (const w of answer.warnings ?? []) out.push(warningSentence(w));
  return out;
}

/** A refusal in the answer (`ok: false`) as an error with the server text. */
export function throwIfRefused(answer: WriteAnswer | void | null, fallback: string): void {
  if (answer && answer.ok === false) throw new Refused(answer.error || fallback);
}

/** A stored value and its version: an IAM row version, a section read, or null (the API has no version for it). */
export interface Versioned<V, K = string | null> {
  value: V;
  version: K;
}

export interface ListTarget<V, K = string | null> {
  /** The stored list now, with its version. */
  load: () => Promise<Versioned<V, K>>;
  /** Writes the list; a stale version throws ConfigConflictError (HTTP 409). `from`: the list the edit started from. */
  put: (value: V, version: K, from: V) => Promise<WriteAnswer | void>;
  same: (a: V, b: V) => boolean;
}

/** The list changed after the page showed it: a 409, or with no version a fresh read that differs. `fresh` is the read after the refusal, with its version; absent when that read failed. */
export class ListChangedError extends Error {
  fresh?: Versioned<unknown, unknown>;
  constructor(message: string, fresh?: Versioned<unknown, unknown>) {
    super(message);
    this.fresh = fresh;
  }
}

/** The edit no longer applies: the item it changes is gone or changed. `fresh` is the read after the refusal, with its version. */
export class EditGoneError extends Error {
  fresh?: Versioned<unknown, unknown>;
  constructor(message: string, fresh?: Versioned<unknown, unknown>) {
    super(message);
    this.fresh = fresh;
  }
}

/**
 * One list write of `edit` on `base`, the list as the user saw it. With a
 * version the server checks it (If-Match). With none, a fresh read must
 * equal `base`: that narrows the lost-update window to the read and the
 * write, but cannot close it. A refusal carries a fresh read of the list
 * with its version (`fresh`): an editor takes its next base from it (`rebaseEdit`).
 */
export async function writeList<V, K>(target: ListTarget<V, K>, base: Versioned<V, K>, edit: (current: V) => V | null): Promise<WriteAnswer | void> {
  const freshList = async (): Promise<Versioned<V, K> | undefined> => {
    try {
      return await target.load();
    } catch {
      return undefined;
    }
  };
  let from = base;
  if (base.version === null) {
    const fresh = await target.load();
    if (!target.same(fresh.value, base.value)) throw new ListChangedError('The list changed', fresh);
    from = fresh;
  }
  const next = edit(from.value);
  if (next === null) throw new EditGoneError('The edit no longer applies', (await freshList()) ?? from);
  try {
    const answer = await target.put(next, from.version, from.value);
    throwIfRefused(answer, 'The proxy did not save the change');
    return answer;
  } catch (e) {
    if (e instanceof ConfigConflictError) throw new ListChangedError(e.message, await freshList());
    throw e;
  }
}

const same = (a: unknown, b: unknown) => JSON.stringify(a) === JSON.stringify(b);
const isObj = (v: unknown): v is Record<string, unknown> => v !== null && typeof v === 'object' && !Array.isArray(v);

/** The path of a field of a row: its top-level name, or a name inside a map such as headers. Names only; a header name may hold a dot. */
export const fieldPath = (...parts: string[]) => parts.join('\u0000');

/** The fields of a row as leaves: a plain object (headers, the object selector) is one level of leaves. */
function leaves(row: object): Map<string, unknown> {
  const out = new Map<string, unknown>();
  for (const [k, v] of Object.entries(row)) {
    if (isObj(v) && !WHOLE_FIELDS.includes(k)) for (const [k2, v2] of Object.entries(v)) out.set(fieldPath(k, k2), v2);
    else out.set(fieldPath(k), v);
  }
  return out;
}

/** `row` with the value of `from` at each path; a path that `from` lacks is removed. */
function withPaths<R extends object>(row: R, from: object, paths: readonly string[]): R {
  const src = leaves(from);
  const out: Record<string, unknown> = { ...(row as Record<string, unknown>) };
  for (const path of paths) {
    const [top, sub] = path.split('\u0000');
    const v = src.get(path);
    if (sub === undefined) {
      if (v === undefined) delete out[top];
      else out[top] = v;
      continue;
    }
    const inner = { ...(isObj(out[top]) ? (out[top] as Record<string, unknown>) : {}) };
    if (v === undefined) delete inner[sub];
    else inner[sub] = v;
    if (Object.keys(inner).length === 0 && !(top in from)) delete out[top];
    else out[top] = inner;
  }
  return out as R;
}

/** What a secret field is worth in a merge: the paths where the server's stored secret is not the one that the dialog opened with. Null: not known. */
export type SecretsChanged = ReadonlySet<string> | null;

export interface MergeOptions {
  labels?: Record<string, string>;
  /** Is this field a secret that the proxy never sends (a mask stands for it)? */
  isSecret?: (path: string) => boolean;
  /** The secrets that changed on the server since the dialog opened (fingerprints). Null or absent: not known, so a typed secret asks a tick. */
  secretsChanged?: SecretsChanged;
  /** Fields the proxy works out from the others: never merged, the base value stays. */
  derived?: readonly string[];
  /** Paths that an earlier rebase took from the other admin into a unit or linked set with your change (`EditBase.mixed`). */
  mixed?: readonly string[];
  /** The words for a field from the base: its label, the row that owns it, and its tick line (default: the field's label, this row). */
  describe?: (path: string, base: object) => FieldWords | undefined;
}

/** How a sentence names a field that a row carries from another row (a group's members in its rule). */
export interface FieldWords {
  label: string;
  /** The row that owns the field: "group engineering". */
  owner?: string;
  /** The tick line while their value goes with your change. */
  tick?: string;
}

export interface Conflict {
  path: string;
  label: string;
  /** Their value of this field goes with your change of the same unit or linked set: the save writes their value. */
  mix?: true;
  /** No change by the other admin shows in this unit: only a secret with no fingerprint (`unseen`) may have changed. */
  maybe?: true;
  /** A secret whose change no fingerprint shows. */
  unseen?: true;
  /** The tick line (`FieldWords.tick`). */
  tick?: string;
}

export interface Merge<R> {
  /** The row to write: the other admin's value for each field that only they changed, yours for the rest. */
  merged: R;
  /** Fields that you and another admin both changed to different values: each needs a tick before the write replaces the other admin's value. */
  conflicts: Conflict[];
  /** Fields that only the other admin changed: their value stays. */
  kept: string[];
  /** The paths that only the other admin changed (a secret: when its mask moved, such as a new header): the draft takes their values. */
  adopted: string[];
  /** Of `adopted`: the paths taken into a unit or linked set with your change; each asks a tick (`mix`). */
  mixed: string[];
}

const labelOf = (path: string, labels: Record<string, string>) => {
  const [top, sub] = path.split('\u0000');
  if (sub !== undefined && labels[`${top}.${sub}`]) return inSentence(labels[`${top}.${sub}`]);
  const name = inSentence(labels[top] ?? top.replace(/_/g, ' '));
  return sub === undefined ? name : `${name} ${sub.replace(/_/g, ' ')}`;
};

/** The fields that go with `top` in one write: its unit and the other side of each linked set that holds it. */
function bundleOf(top: string): Set<string> {
  const out = new Set(unitOf(top));
  for (const [one, other] of LINKED_FIELDS) {
    if (one.includes(top)) for (const name of other) out.add(name);
    if (other.includes(top)) for (const name of one) out.add(name);
  }
  return out;
}

/** THE three-way merge of a row dialog by unit: a unit both changed (or linked) takes each field from the side that changed it, with a tick. */
export function mergeEdit<R extends object>(origin: R, base: R, draft: R, opts: MergeOptions = {}): Merge<R> {
  const labels = opts.labels ?? {};
  const [o, b, d] = [leaves(origin), leaves(base), leaves(draft)];
  const merged: Record<string, unknown> = {};
  const conflicts: Conflict[] = [];
  const kept: string[] = [];
  const adopted: string[] = [];
  const mixed: string[] = [];
  const put = (path: string, v: unknown) => {
    if (v === undefined) return;
    const [top, sub] = path.split('\u0000');
    if (sub === undefined) merged[top] = v;
    else merged[top] = { ...(merged[top] as Record<string, unknown> | undefined), [sub]: v };
  };
  const isSecret = (path: string) => opts.isSecret?.(path) ?? false;
  const label = (path: string) => opts.describe?.(path, base)?.label ?? (isSecret(path) ? `${labelOf(path, labels)} (a secret)` : labelOf(path, labels));
  const yours = (path: string) => !same(d.get(path), o.get(path));
  const theirs = (path: string) => !same(b.get(path), o.get(path)) || (isSecret(path) && (opts.secretsChanged ? opts.secretsChanged.has(path) : o.has(path) || b.has(path)));
  const top = (path: string) => path.split('\u0000')[0];
  const unseen = (path: string) => isSecret(path) && !opts.secretsChanged && (o.has(path) || b.has(path)) && same(b.get(path), o.get(path));
  const seen = (path: string) => theirs(path) && !unseen(path);
  // A unit where only a secret that no print shows may have changed: each field of it asks a tick (`maybe`).
  const maybeConflicts = (group: readonly string[]): Conflict[] =>
    group.filter((path) => yours(path) || theirs(path)).map((path) => ({ path, label: label(path), maybe: true as const, ...(unseen(path) ? { unseen: true as const } : {}) }));
  // A unit (or linked set) that both changed: each field from the side that changed it.
  const mixBlock = (group: readonly string[]) => {
    for (const path of group) {
      const [y, t] = [yours(path), theirs(path)];
      if (!y && t) {
        // Their value; for a secret their mask, so the stored secret stays.
        put(path, b.get(path));
        if (!same(b.get(path), o.get(path))) {
          adopted.push(path);
          mixed.push(path);
        }
        if (unseen(path)) conflicts.push({ path, label: label(path), unseen: true });
        else {
          kept.push(label(path));
          conflicts.push({ path, label: label(path), mix: true });
        }
        continue;
      }
      put(path, d.get(path));
      if (y && t && !same(d.get(path), b.get(path))) conflicts.push({ path, label: label(path), ...(unseen(path) ? { unseen: true as const } : {}) });
    }
  };
  const derived = [...new Set([...o.keys(), ...b.keys(), ...d.keys()])].filter((path) => opts.derived?.includes(top(path)));
  for (const path of derived) put(path, b.get(path));
  const paths = [...new Set([...o.keys(), ...b.keys(), ...d.keys()])].filter((path) => !derived.includes(path));
  // The write differs from the base here: another value, or a secret whose print moved under the same mask.
  const differs = (path: string) => !same(d.get(path), b.get(path)) || (isSecret(path) && (opts.secretsChanged?.has(path) ?? false));
  const touched = (names: readonly string[], by: (path: string) => boolean) => paths.some((path) => names.includes(top(path)) && by(path) && differs(path));
  // Paths of linked sets where one side changed one set and the other side the other set.
  const linked = new Set<string>();
  for (const [one, other] of LINKED_FIELDS) {
    if (!(touched(one, yours) && touched(other, theirs)) && !(touched(one, theirs) && touched(other, yours))) continue;
    for (const path of paths) if ([...one, ...other].includes(top(path)) && (yours(path) || theirs(path))) linked.add(path);
  }
  // The fields by unit, in the order they come: a field outside `MERGE_UNITS` (a header too) is a unit of its own.
  const units = new Map<string, string[]>();
  for (const path of paths) {
    const unit = unitOf(top(path));
    const key = unit.length > 1 || MERGE_UNITS.includes(unit) ? unit.join('\u0001') : path;
    units.set(key, [...(units.get(key) ?? []), path]);
  }
  for (const group of units.values()) {
    if (group.some((path) => linked.has(path))) {
      mixBlock(group);
      continue;
    }
    if (!group.some(yours)) {
      for (const path of group) {
        put(path, b.get(path));
        const secret = isSecret(path);
        if (theirs(path) && (!secret || !same(b.get(path), o.get(path)) || opts.secretsChanged?.has(path))) kept.push(label(path));
        if (!same(b.get(path), o.get(path))) adopted.push(path);
      }
      continue;
    }
    if (!group.some(theirs) || !group.some(differs)) {
      for (const path of group) put(path, d.get(path));
      continue;
    }
    if (group.some(seen)) mixBlock(group);
    else {
      for (const path of group) put(path, d.get(path));
      conflicts.push(...maybeConflicts(group));
    }
  }
  // A value an earlier rebase took from the other admin still goes with a change of yours: it asks its tick again.
  for (const path of opts.mixed ?? []) {
    if (conflicts.some((c) => c.path === path) || !same(d.get(path), b.get(path))) continue;
    const bundle = bundleOf(top(path));
    if (paths.some((p) => bundle.has(top(p)) && yours(p))) conflicts.push({ path, label: label(path), mix: true });
  }
  const ticks = conflicts.map((c) => {
    const tick = opts.describe?.(c.path, base)?.tick;
    return tick ? { ...c, tick } : c;
  });
  return { merged: merged as R, conflicts: ticks, kept, adopted, mixed };
}

/** The fingerprints of a row's secrets, by field path; null when the proxy gave none. */
export type Prints = Map<string, string> | null;

/** The secret fields whose fingerprint differs between two reads. Null when one of them is not known. */
export function changedSecrets(before: Prints, after: Prints): ReadonlySet<string> | null {
  if (!before || !after) return null;
  return new Set([...new Set([...before.keys(), ...after.keys()])].filter((k) => before.get(k) !== after.get(k)));
}

const sameVersion = (a: unknown, b: unknown) => (a instanceof SectionRead && b instanceof SectionRead ? a.sameVersion(b) : a instanceof RowRead ? a.sameVersion(b) : a === b);
/** The same stored version, whichever read gave it (an IAM row's lane mark may differ). */
const sameStoredVersion = (a: unknown, b: unknown) => (a instanceof RowRead ? a.sameTag(b) : sameVersion(a, b));
let reads = 0;

/** Where the row of a dialog is in a read: its index, or -1 (removed). `prev`: the base the dialog holds now. */
export type Locate<R> = (list: readonly R[], prev: { row: R; index: number; list: { value: readonly R[] } } | null) => number;
/** A row found by its name: a renamed row is a removed one (no rename detection). */
export const byName =
  <R extends { name: string }>(name: string): Locate<R> =>
  (list) =>
    list.findIndex((r) => r.name === name);
/** An IAM row, found by its id. */
export const byId =
  <R extends { id: number }>(id: number): Locate<R> =>
  (list) =>
    list.findIndex((r) => r.id === id);
/** A row with no name (a permission rule): the same rule anywhere, else its slot while every other rule is as it was; else removed. `own`: the part of a row that is the rule. */
export const bySlot =
  <R>(at: number, own: (row: R) => unknown = (row) => row): Locate<R> =>
  (list, prev) => {
    if (!prev) return at < list.length ? at : -1;
    const eq = (a: R, b: R) => same(own(a), own(b));
    const kept = list.findIndex((r) => eq(r, prev.row));
    if (kept !== -1) return kept;
    const was = prev.list.value;
    return list.length === was.length && list.every((r, j) => j === prev.index || eq(r, was[j])) ? prev.index : -1;
  };

/** THE base of a row dialog: ONE read gives the row, the list with its version and the prints probed with it; `of` is the only maker. */
export class RowBase<R extends object, K = unknown> {
  private constructor(
    readonly row: R,
    /** Where the row is in the list. */
    readonly index: number,
    /** The list of the same read with its version: the save edits this list and sends this version. */
    readonly list: Versioned<R[], K>,
    /** Finds the row in a later read. */
    readonly locate: Locate<R>,
    /** The prints of the row's secrets, probed with this version (a stale probe fails closed to null). */
    readonly prints: Promise<Prints>,
    /** Which read this is: a tick of a secret holds for this read only. */
    readonly read: number,
  ) {}

  /** The row that `locate` finds in one read; null when the read has no such row. `prev`: the base it follows. */
  static of<R extends object, K>(read: Versioned<readonly R[], K>, locate: Locate<R>, printsOf?: (version: K, row: R) => Promise<Prints>, prev: RowBase<R, K> | null = null): RowBase<R, K> | null {
    const index = locate(read.value, prev);
    const row = index === -1 ? undefined : read.value[index];
    if (!row) return null;
    const prints = printsOf ? printsOf(read.version, row).catch(() => null) : Promise.resolve(null);
    return new RowBase(row, index, { value: [...read.value], version: read.version }, locate, prints, ++reads);
  }

  /** Nothing moved: the same version and the same list. */
  sameAs(other: RowBase<R, K>): boolean {
    return sameVersion(this.list.version, other.list.version) && same(this.list.value, other.list.value);
  }

  /** The same stored version and list, maybe from a newer read. */
  sameStored(other: RowBase<R, K>): boolean {
    return sameStoredVersion(this.list.version, other.list.version) && same(this.list.value, other.list.value);
  }

  /** `list` of the same version with this row replaced by `row`, at its index (its place is the server's). */
  withRow(list: readonly R[], row: R): R[] {
    return list.map((r, i) => (i === this.index ? row : r));
  }
}

/** What a row dialog edits against: the base it opened with and the latest base. `base` null: the last read failed, so Save waits. */
export interface EditBase<R extends object, K = unknown> {
  readonly origin: RowBase<R, K>;
  /** The row that the draft is a change of: the opened row, with the other admin's values of the units that only they changed. */
  readonly from: R;
  readonly base: RowBase<R, K> | null;
  /** The secrets whose prints differ between `origin` and `base`; null: not known. */
  readonly secretsChanged: SecretsChanged;
  /** After a rebase: the row the dialog shows, the draft merged onto the new base (what the save writes). */
  readonly shown: R | null;
  /** The paths taken from the other admin into a unit or linked set with your change: each asks a tick while it goes with one. */
  readonly mixed: readonly string[];
}

/** The edit of a dialog that just opened: its base is the read it opened with. */
export const openEdit = <R extends object, K>(base: RowBase<R, K>): EditBase<R, K> => ({ origin: base, from: base.row, base, secretsChanged: new Set(), shown: null, mixed: [] });

/** How a row dialog shows a row in its form and makes the row its form saves. */
export interface RowForm<R extends object, F> {
  /** The form that shows `row` (null: a new row); `prev`: the form now, so a typed secret stays typed. */
  formOf: (row: R | null, prev?: F) => F;
  /** The row that `form` saves, as a change of `from` (null: a new row). */
  rowOf: (form: F, from: R | null) => R;
  merge?: MergeOptions;
}

/** A tick: your value of `path` replaces the other admin's value, while the base still holds `base` there. */
export interface Tick {
  readonly path: string;
  readonly base: unknown;
}

/** What a tick of `path` is given against: the base value, or for a secret (a mask on both sides) the read itself. */
export function tickBase<R extends object, K>(base: RowBase<R, K>, path: string, opts: MergeOptions = {}): unknown {
  return opts.isSecret?.(path) ? `read:${base.read}` : leaves(base.row).get(path);
}

export interface EditJudgment<R> {
  /** The draft merged onto the base: the row that a save writes. Null: no base. */
  merge: Merge<R> | null;
  /** The conflicts that no tick given against this base covers. */
  pending: Conflict[];
  /** Save waits: no base, or a pending conflict. */
  waits: boolean;
}

/** THE judgment of a row dialog: the merge of the draft onto the base, and the conflicts that no live tick covers. */
export function judgeEdit<R extends object, K>(edit: EditBase<R, K>, draft: R, ticks: readonly Tick[], opts: MergeOptions = {}): EditJudgment<R> {
  const base = edit.base;
  if (!base) return { merge: null, pending: [], waits: true };
  const merge = mergeEdit(edit.from, base.row, draft, { ...opts, secretsChanged: edit.secretsChanged, mixed: edit.mixed });
  const pending = merge.conflicts.filter((c) => !ticks.some((t) => t.path === c.path && same(t.base, tickBase(base, c.path, opts))));
  return { merge, pending, waits: pending.length > 0 };
}

/** The row that a save writes, and the base whose list and version it is sent with. Throws while Save waits. */
export function editWrite<R extends object, K>(edit: EditBase<R, K>, draft: R, ticks: readonly Tick[], opts: MergeOptions = {}): { base: RowBase<R, K>; merged: R } {
  const j = judgeEdit(edit, draft, ticks, opts);
  if (!edit.base || !j.merge) throw new Error('The current values did not load, so nothing was saved. Select Read Again');
  if (j.waits) throw new Error(`Tick each field that your value must replace, then save again: ${j.pending.map((c) => c.label).join(', ')}`);
  return { base: edit.base, merged: j.merge.merged };
}

/** The dialog's next edit after a refused save, and the sentence to show (null: nothing moved, only the read is newer). */
export interface Rebase<R extends object, K> {
  edit: EditBase<R, K>;
  text: string | null;
  /** The row is gone from the read. */
  removed?: true;
}

/** A save whose row another admin removed: nothing was saved, and a dialog of the page closes with the sentence. */
export class RowRemoved extends Error {}

export interface RebaseOptions<R, K> extends MergeOptions {
  /** The prints of a row's secrets in one read. */
  printsOf?: (version: K, row: R) => Promise<Prints>;
}

/** The name of a row in a sentence: its name, else nothing (a permission rule). */
const nameOf = (row: object) => {
  const name = (row as { name?: unknown }).name;
  return typeof name === 'string' ? ` ${name}` : '';
};

/** THE sentence of a row that another admin removed. */
const removedText = (noun: string, name: string) => `The ${noun}${name} was removed by another admin, so nothing was saved`;

/** The sentence when a read has no row of the dialog's (another admin removed it); null while the row is there or the read failed. */
export function removedSentence<R extends object, K>(edit: EditBase<R, K>, fresh: Versioned<unknown, unknown> | undefined, noun: string): string | null {
  if (!fresh || !Array.isArray(fresh.value)) return null;
  const base = RowBase.of(fresh as Versioned<R[], K>, edit.origin.locate, undefined, edit.base ?? edit.origin);
  return base === null ? removedText(noun, nameOf(edit.origin.row)) : null;
}

/** THE rebase of a row dialog: a read that moved (row, list or version) is the next base, the draft stays; no read: no base. */
// `changed`: the sentence when no field of the row moved. A removed row keeps the base. Null: nothing moved.
export async function rebaseOnto<R extends object, K>(
  edit: EditBase<R, K>,
  fresh: Versioned<unknown, unknown> | undefined,
  draft: R,
  noun: string,
  changed: string,
  opts: RebaseOptions<R, K> = {},
): Promise<Rebase<R, K> | null> {
  const name = nameOf(edit.origin.row);
  if (!fresh || !Array.isArray(fresh.value)) {
    return { edit: { ...edit, base: null }, text: `Nothing was saved, and the current ${noun} did not load. Your changes are kept: select Read Again` };
  }
  const base = RowBase.of(fresh as Versioned<R[], K>, edit.origin.locate, opts.printsOf, edit.base ?? edit.origin);
  if (base === null) return { edit, text: removedText(noun, name), removed: true };
  if (edit.base && base.sameAs(edit.base)) return null;
  // The same stored row in a newer read: the dialog takes it, so its next save walks from the newer mark.
  if (edit.base && base.sameStored(edit.base)) return { edit: { ...edit, base }, text: null };
  const [before, after] = await Promise.all([edit.origin.prints, base.prints]);
  const secretsChanged = changedSecrets(before, after);
  const m = mergeEdit(edit.from, base.row, draft, { ...opts, secretsChanged, mixed: edit.mixed });
  const mixed = [...new Set([...edit.mixed, ...m.mixed])];
  const next: EditBase<R, K> = { origin: edit.origin, from: withPaths(edit.from, base.row, m.adopted), base, secretsChanged, shown: m.merged, mixed };
  // The lines that the dialog asks ticks for next: the sentence names the same fields.
  const asked = judgeEdit(next, m.merged, [], opts).pending;
  if (m.kept.length === 0 && asked.length === 0) return { edit: next, text: `${changed}. Your changes are kept: save again to add them to the stored ${noun}` };
  const owners = [...new Set([...m.adopted, ...asked.map((c) => c.path)].map((path) => opts.describe?.(path, base.row)?.owner ?? `${noun}${name}`))];
  const parts = [`Another admin changed the ${owners.join(' and the ')} after you opened this dialog, so nothing was saved`];
  if (m.kept.length > 0) parts.push(`Their change stays: ${m.kept.join(', ')}`);
  const labels = (cs: Conflict[]) => cs.map((c) => c.label).join(', ');
  const [sure, unseenOnes, yoursOnes, mixOnes] = [asked.filter((c) => !c.maybe && !c.unseen && !c.mix), asked.filter((c) => c.unseen), asked.filter((c) => c.maybe && !c.unseen), asked.filter((c) => c.mix)];
  if (sure.length > 0) parts.push(`You both changed: ${labels(sure)}`);
  if (mixOnes.length > 0) parts.push(`Their change and yours are parts of one setting, so the save writes them together: ${labels(mixOnes)}`);
  if (unseenOnes.length > 0) parts.push(`The proxy cannot show if another admin changed: ${labels(unseenOnes)}${yoursOnes.length > 0 ? `. It goes with your change: ${labels(yoursOnes)}` : ''}`);
  else if (yoursOnes.length > 0) parts.push(`These go with your change: ${labels(yoursOnes)}`);
  if (mixOnes.length > 0) parts.push('Tick each one to save the values that the form shows, then save again');
  else if (asked.length > 0) parts.push('Tick each one that your value must replace, then save again');
  else parts.push('Your changes are kept: save again to add them to the stored ' + noun);
  return { edit: next, text: parts.join('. ') };
}

/** `rebaseOnto` the read that a refusal carries; null for an error that is no refusal. */
export function rebaseEdit<R extends object, K>(edit: EditBase<R, K>, e: unknown, draft: R, noun: string, changed: string, opts: RebaseOptions<R, K> = {}): Promise<Rebase<R, K> | null> {
  if (!(e instanceof ListChangedError || e instanceof EditGoneError)) return Promise.resolve(null);
  return rebaseOnto(edit, e.fresh, draft, noun, changed, opts);
}

/** How a page writes the rows of one dialog kind. */
export interface RowWrite<R extends object, K> extends RebaseOptions<R, K> {
  target: ListTarget<R[], K>;
  /** The row in a sentence: "rule", "destination". */
  noun: string;
  /** The sentence when the list moved but no field of the row did. */
  changed: string;
  /** The list that the save writes: the merged row in its place (default `base.withRow`). */
  write?: (cur: R[], base: RowBase<R, K>, merged: R) => R[] | null;
}

/** The base of a dialog that a page opens on `locate` in a read (`list`, `version`); null when the read has no such row. */
export const openRow = <R extends object, K>(read: Versioned<readonly R[], K>, locate: Locate<R>, how: Pick<RowWrite<R, K>, 'printsOf'>): EditBase<R, K> | null => {
  const base = RowBase.of(read, locate, how.printsOf);
  return base ? openEdit(base) : null;
};

/**
 * THE save of a row dialog: the draft merged onto the base, sent with the version of that base (never the page's).
 * A refusal rebases the dialog (`rebased`, only while it is open) and throws the sentence for it; no base: nothing is sent.
 */
export async function saveRow<R extends object, K>(how: RowWrite<R, K>, edit: EditBase<R, K>, draft: R, ticks: readonly Tick[], rebased: (next: EditBase<R, K>) => void): Promise<WriteAnswer | void> {
  const { base, merged } = editWrite(edit, draft, ticks, how);
  const write = how.write ?? ((cur: R[], b: RowBase<R, K>, row: R) => b.withRow(cur, row));
  try {
    return await writeList(how.target, base.list, (cur) => write(cur, base, merged));
  } catch (e) {
    const again = await rebaseEdit(edit, e, draft, how.noun, how.changed, how);
    // A refusal whose new read shows no change: the draft and the base stay.
    if (!again && (e instanceof ListChangedError || e instanceof EditGoneError)) throw new Error(`${how.changed}. Your changes are kept: save again`, { cause: e });
    if (!again) throw e;
    if (again.removed) throw new RowRemoved(again.text ?? '', { cause: e });
    rebased(again.edit);
    throw new Error(again.text ?? `${how.changed}. Your changes are kept: save again`, { cause: e });
  }
}

/** Read Again of a row dialog: a read of the stored row as the next base; answers the sentence (null: nothing moved). */
export async function readRowAgain<R extends object, K>(how: RowWrite<R, K>, edit: EditBase<R, K>, draft: R, rebased: (next: EditBase<R, K>) => void): Promise<string | null> {
  const again = await rebaseOnto(edit, await how.target.load().catch(() => undefined), draft, how.noun, how.changed, how);
  if (again) rebased(again.edit);
  return again?.text ?? null;
}

/** A list inside a config section: read with its version, written with If-Match. */
export function sectionListTarget<V, Wire>(qc: QueryClient, section: SectionName, pick: (body: Wire) => V, wrap: (value: V) => Wire, same: (a: V, b: V) => boolean = (a, b) => JSON.stringify(a) === JSON.stringify(b)): ListTarget<V, SectionRead<unknown> | null> {
  return {
    load: async () => {
      const read = await getSectionVersioned<Wire>(section);
      return { value: pick(read.body), version: read };
    },
    put: (value, version) => {
      if (!version) throw new SectionVersionMissingError(section);
      return applySection(qc, section, wrap(value), version);
    },
    same,
  };
}

/** How a page writes one row of a list from a confirm press (`pressListRow`, `checkListRow`). */
export interface HeldListWrite<R extends object, K> extends RebaseOptions<R, K> {
  target: ListTarget<R[], K>;
  noun: string;
  /** The sentence when the list moved but no field of the row did. */
  changed: string;
}

/** The fields of a row that differ between two reads, with their labels; a secret by its prints (null prints: each secret may have changed). */
async function changesOf<R extends object, K>(how: HeldListWrite<R, K>, before: RowBase<R, K>, after: RowBase<R, K>): Promise<Change[]> {
  const labels = how.labels ?? {};
  const isSecret = (path: string) => how.isSecret?.(path) ?? false;
  const [a, b] = [leaves(before.row), leaves(after.row)];
  const secrets = changedSecrets(...(await Promise.all([before.prints, after.prints])));
  const paths = [...new Set([...a.keys(), ...b.keys()])];
  const moved = paths.filter((p) => !same(a.get(p), b.get(p)) || (isSecret(p) && (secrets ? secrets.has(p) : true)));
  return moved.map((path) => ({ path, label: isSecret(path) ? `${labelOf(path, labels)} (a secret)` : labelOf(path, labels) }));
}

/** THE refusal of a held list row: the row in the read after it, and the line that names what changed. */
async function staleListRow<R extends object, K>(how: HeldListWrite<R, K>, base: RowBase<R, K>, fresh: Versioned<unknown, unknown> | undefined): Promise<never> {
  const name = nameOf(base.row);
  if (!fresh || !Array.isArray(fresh.value)) throw new Error(`${how.changed}, and the current ${how.noun} did not load. Press again to read it`);
  const next = RowBase.of(fresh as Versioned<R[], K>, base.locate, how.printsOf, base);
  if (!next) throw new RowStale(removedText(how.noun, name), null);
  const changed = await changesOf(how, base, next);
  const again = `The dialog shows the stored ${how.noun} now: press again to apply your change`;
  const line = changed.length > 0 ? `Another admin changed the ${how.noun}${name} (${changed.map((c) => c.label).join(', ')}) after this dialog opened, so nothing was saved. ${again}` : `${how.changed}. ${again}`;
  throw new RowStale(line, { row: next.row, version: next }, changed);
}

/** THE list write of a confirm press: `change` of the held row, sent with the version of the held read; a refusal is a `RowStale`. */
export async function pressListRow<R extends object, K>(how: HeldListWrite<R, K>, held: Held<R, RowBase<R, K>>, change: (cur: R[], row: R) => R[] | null): Promise<WriteAnswer | void> {
  const base = held.version;
  try {
    return await writeList(how.target, base.list, (cur) => change(cur, base.row));
  } catch (e) {
    if (e instanceof ListChangedError || e instanceof EditGoneError) return staleListRow(how, base, e.fresh);
    throw e;
  }
}

/** For a route that takes no version: a fresh read must still show the held row, else a `RowStale`. */
export async function checkListRow<R extends object, K>(how: HeldListWrite<R, K>, held: Held<R, RowBase<R, K>>): Promise<void> {
  const base = held.version;
  const fresh = await how.target.load();
  const now = RowBase.of(fresh, base.locate);
  if (now && same(now.row, base.row)) return;
  await staleListRow(how, base, fresh);
}
