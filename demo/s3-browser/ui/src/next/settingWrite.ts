// The write model of Settings on the new interface (#214): what an answer tells the page, and a list write that loses no edit. No React.
import type { QueryClient } from '@tanstack/react-query';
import { ConfigConflictError, getSectionVersioned, SectionRead, SectionVersionMissingError, type SectionApplyResponse, type SectionName } from '../adminApi';
import { applySection, persistFailureText } from '../applySection';
import { Refused } from './retryOffer';
import { fieldSentence } from './usersView';
import { LINKED_FIELDS, MERGE_UNITS, unitOf } from '../mergeUnits';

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
  /** Writes the list; a stale version throws ConfigConflictError (HTTP 409). */
  put: (value: V, version: K) => Promise<WriteAnswer | void>;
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
    const answer = await target.put(next, from.version);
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
    if (isObj(v)) for (const [k2, v2] of Object.entries(v)) out.set(fieldPath(k, k2), v2);
    else out.set(fieldPath(k), v);
  }
  return out;
}

/** What a secret field is worth in a merge: the paths where the server's stored secret is not the one that the dialog opened with. Null: not known. */
export type SecretsChanged = ReadonlySet<string> | null;

export interface MergeOptions {
  labels?: Record<string, string>;
  /** Is this field a secret that the proxy never sends (a mask stands for it)? */
  isSecret?: (path: string) => boolean;
  /** The secrets that changed on the server since the dialog opened (fingerprints). Null or absent: not known, so a typed secret asks a tick. */
  secretsChanged?: SecretsChanged;
}

export interface Conflict {
  path: string;
  label: string;
}

export interface Merge<R> {
  /** The row to write: the other admin's value for each field that only they changed, yours for the rest. */
  merged: R;
  /** Fields that you and another admin both changed to different values: each needs a tick before the write replaces the other admin's value. */
  conflicts: Conflict[];
  /** Fields that only the other admin changed: their value stays. */
  kept: string[];
}

const labelOf = (path: string, labels: Record<string, string>) => {
  const [top, sub] = path.split('\u0000');
  const name = labels[top] ?? top.charAt(0).toUpperCase() + top.slice(1).replace(/_/g, ' ');
  return sub === undefined ? name : `${name} ${sub}`;
};

/** THE three-way merge of a row dialog by unit (`MERGE_UNITS`, else one field): a unit one side changed takes that side whole; one both changed, or linked (`LINKED_FIELDS`) to a unit the other side changed, needs a tick on each field. */
export function mergeEdit<R extends object>(origin: R, base: R, draft: R, opts: MergeOptions = {}): Merge<R> {
  const labels = opts.labels ?? {};
  const [o, b, d] = [leaves(origin), leaves(base), leaves(draft)];
  const merged: Record<string, unknown> = {};
  const conflicts: Conflict[] = [];
  const kept: string[] = [];
  const put = (path: string, v: unknown) => {
    if (v === undefined) return;
    const [top, sub] = path.split('\u0000');
    if (sub === undefined) merged[top] = v;
    else merged[top] = { ...(merged[top] as Record<string, unknown> | undefined), [sub]: v };
  };
  const label = (path: string) => (opts.isSecret?.(path) ? `${labelOf(path, labels)} (a secret)` : labelOf(path, labels));
  const yours = (path: string) => !same(d.get(path), o.get(path));
  const theirs = (path: string) => {
    const secret = opts.isSecret?.(path) ?? false;
    return !same(b.get(path), o.get(path)) || (secret && (opts.secretsChanged ? opts.secretsChanged.has(path) : o.has(path) || b.has(path)));
  };
  const paths = [...new Set([...o.keys(), ...b.keys(), ...d.keys()])];
  const top = (path: string) => path.split('\u0000')[0];
  const touched = (names: readonly string[], by: (path: string) => boolean) => paths.some((path) => names.includes(top(path)) && by(path) && !same(d.get(path), b.get(path)));
  // Paths of linked sets where one side changed one set and the other side the other set: each asks a tick.
  const linked = new Set<string>();
  for (const [one, other] of LINKED_FIELDS) {
    if (!(touched(one, yours) && touched(other, theirs)) && !(touched(one, theirs) && touched(other, yours))) continue;
    for (const path of paths) if ([...one, ...other].includes(top(path)) && (yours(path) || theirs(path))) linked.add(path);
  }
  // The fields by unit, in the order they come: a field outside `MERGE_UNITS` (a header too) is a unit of its own.
  const units = new Map<string, string[]>();
  for (const path of paths) {
    const unit = unitOf(path.split('\u0000')[0]);
    const key = unit.length > 1 || MERGE_UNITS.includes(unit) ? unit.join('\u0001') : path;
    units.set(key, [...(units.get(key) ?? []), path]);
  }
  for (const group of units.values()) {
    if (group.some((path) => linked.has(path))) {
      for (const path of group) put(path, d.get(path));
      for (const path of group) if (yours(path) || theirs(path)) conflicts.push({ path, label: label(path) });
      continue;
    }
    if (!group.some(yours)) {
      for (const path of group) {
        put(path, b.get(path));
        const secret = opts.isSecret?.(path) ?? false;
        if (theirs(path) && (!secret || !same(b.get(path), o.get(path)) || opts.secretsChanged?.has(path))) kept.push(label(path));
      }
      continue;
    }
    for (const path of group) put(path, d.get(path));
    if (group.some(theirs) && group.some((path) => !same(d.get(path), b.get(path)))) {
      for (const path of group) if (yours(path) || theirs(path)) conflicts.push({ path, label: label(path) });
    }
  }
  return { merged: merged as R, conflicts, kept };
}

/** The fingerprints of a row's secrets, by field path; null when the proxy gave none. */
export type Prints = Map<string, string> | null;

/** The secret fields whose fingerprint differs between two reads. Null when one of them is not known. */
export function changedSecrets(before: Prints, after: Prints): ReadonlySet<string> | null {
  if (!before || !after) return null;
  return new Set([...new Set([...before.keys(), ...after.keys()])].filter((k) => before.get(k) !== after.get(k)));
}

const sameVersion = (a: unknown, b: unknown) => (a instanceof SectionRead && b instanceof SectionRead ? a.sameVersion(b) : a === b);
let reads = 0;

/** THE base of a row dialog: ONE read gives the row, the list with its version and the prints probed with it; `of` is the only maker. */
export class RowBase<R extends { name: string }, K = unknown> {
  private constructor(
    readonly row: R,
    /** The list of the same read with its version: the save edits this list and sends this version. */
    readonly list: Versioned<R[], K>,
    /** The prints of the row's secrets, probed with this version (a stale probe fails closed to null). */
    readonly prints: Promise<Prints>,
    /** Which read this is: a tick of a secret holds for this read only. */
    readonly read: number,
  ) {}

  /** The row `name` of one read; null when the read has no such row. */
  static of<R extends { name: string }, K>(read: Versioned<readonly R[], K>, name: string, printsOf?: (version: K, row: R) => Promise<Prints>): RowBase<R, K> | null {
    const row = read.value.find((r) => r.name === name);
    if (!row) return null;
    const prints = printsOf ? printsOf(read.version, row).catch(() => null) : Promise.resolve(null);
    return new RowBase(row, { value: [...read.value], version: read.version }, prints, ++reads);
  }

  /** Nothing moved: the same version and the same list. */
  sameAs(other: RowBase<R, K>): boolean {
    return sameVersion(this.list.version, other.list.version) && same(this.list.value, other.list.value);
  }
}

/** What a row dialog edits against: the base it opened with and the latest base. `base` null: the last read failed, so Save waits. */
export interface EditBase<R extends { name: string }, K = unknown> {
  readonly origin: RowBase<R, K>;
  readonly base: RowBase<R, K> | null;
  /** The secrets whose prints differ between `origin` and `base`; null: not known. */
  readonly secretsChanged: SecretsChanged;
}

/** The edit of a dialog that just opened: its base is the read it opened with. */
export const openEdit = <R extends { name: string }, K>(base: RowBase<R, K>): EditBase<R, K> => ({ origin: base, base, secretsChanged: new Set() });

/** A tick: your value of `path` replaces the other admin's value, while the base still holds `base` there. */
export interface Tick {
  readonly path: string;
  readonly base: unknown;
}

/** What a tick of `path` is given against: the base value, or for a secret (a mask on both sides) the read itself. */
export function tickBase<R extends { name: string }, K>(base: RowBase<R, K>, path: string, opts: MergeOptions = {}): unknown {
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
export function judgeEdit<R extends { name: string }, K>(edit: EditBase<R, K>, draft: R, ticks: readonly Tick[], opts: MergeOptions = {}): EditJudgment<R> {
  const base = edit.base;
  if (!base) return { merge: null, pending: [], waits: true };
  const merge = mergeEdit(edit.origin.row, base.row, draft, { ...opts, secretsChanged: edit.secretsChanged });
  const pending = merge.conflicts.filter((c) => !ticks.some((t) => t.path === c.path && same(t.base, tickBase(base, c.path, opts))));
  return { merge, pending, waits: pending.length > 0 };
}

/** The row that a save writes, and the base whose list and version it is sent with. Throws while Save waits. */
export function editWrite<R extends { name: string }, K>(edit: EditBase<R, K>, draft: R, ticks: readonly Tick[], opts: MergeOptions = {}): { base: RowBase<R, K>; merged: R } {
  const j = judgeEdit(edit, draft, ticks, opts);
  if (!edit.base || !j.merge) throw new Error('The current values did not load, so nothing was saved. Select Read Again');
  if (j.waits) throw new Error(`Tick each field that your value must replace, then save again: ${j.pending.map((c) => c.label).join(', ')}`);
  return { base: edit.base, merged: j.merge.merged };
}

/** The dialog's next edit after a refused save, and the sentence to show. */
export interface Rebase<R extends { name: string }, K> {
  edit: EditBase<R, K>;
  text: string;
}

export interface RebaseOptions<R, K> extends MergeOptions {
  /** The prints of a row's secrets in one read. */
  printsOf?: (version: K, row: R) => Promise<Prints>;
}

/** THE rebase of a row dialog: a read that moved (row, list or version) is the next base, the draft stays; no read: no base. */
// `changed`: the sentence when no field of the row moved. A removed row keeps the base. Null: nothing moved.
export async function rebaseOnto<R extends { name: string }, K>(
  edit: EditBase<R, K>,
  fresh: Versioned<unknown, unknown> | undefined,
  draft: R,
  noun: string,
  changed: string,
  opts: RebaseOptions<R, K> = {},
): Promise<Rebase<R, K> | null> {
  const name = edit.origin.row.name;
  if (!fresh || !Array.isArray(fresh.value)) {
    return { edit: { ...edit, base: null }, text: `Nothing was saved, and the current ${noun} did not load. Your changes are kept: select Read Again` };
  }
  const base = RowBase.of(fresh as Versioned<R[], K>, name, opts.printsOf);
  if (base === null) return { edit, text: `The ${noun} ${name} was removed by another admin, so nothing was saved` };
  if (edit.base && base.sameAs(edit.base)) return null;
  const [before, after] = await Promise.all([edit.origin.prints, base.prints]);
  const next: EditBase<R, K> = { origin: edit.origin, base, secretsChanged: changedSecrets(before, after) };
  const m = mergeEdit(edit.origin.row, base.row, draft, { ...opts, secretsChanged: next.secretsChanged });
  if (m.kept.length === 0 && m.conflicts.length === 0) return { edit: next, text: `${changed}. Your changes are kept: save again to add them to the stored ${noun}` };
  const parts = [`Another admin changed the ${noun} ${name} after you opened this dialog, so nothing was saved`];
  if (m.kept.length > 0) parts.push(`Their change stays: ${m.kept.join(', ')}`);
  if (m.conflicts.length > 0) parts.push(`You both changed: ${m.conflicts.map((c) => c.label).join(', ')}. Tick each one that your value must replace, then save again`);
  else parts.push('Your changes are kept: save again to add them to the stored ' + noun);
  return { edit: next, text: parts.join('. ') };
}

/** `rebaseOnto` the read that a refusal carries; null for an error that is no refusal. */
export function rebaseEdit<R extends { name: string }, K>(edit: EditBase<R, K>, e: unknown, draft: R, noun: string, changed: string, opts: RebaseOptions<R, K> = {}): Promise<Rebase<R, K> | null> {
  if (!(e instanceof ListChangedError || e instanceof EditGoneError)) return Promise.resolve(null);
  return rebaseOnto(edit, e.fresh, draft, noun, changed, opts);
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
