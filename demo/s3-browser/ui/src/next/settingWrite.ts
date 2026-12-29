// The write model of Settings on the new interface (#214): what an answer tells the page, and a list write that loses no edit. No React.
import type { QueryClient } from '@tanstack/react-query';
import { ConfigConflictError, getSectionVersioned, SectionVersionMissingError, type SectionRead, type SectionApplyResponse, type SectionName } from '../adminApi';
import { applySection, persistFailureText } from '../applySection';
import { Refused } from './retryOffer';
import { fieldSentence } from './usersView';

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

/** The list changed after the page showed it: a 409, or with no version a fresh read that differs. `fresh` is the list read after the refusal. */
export class ListChangedError extends Error {
  fresh?: unknown;
  constructor(message: string, fresh?: unknown) {
    super(message);
    this.fresh = fresh;
  }
}

/** The edit no longer applies: the item it changes is gone or changed. `fresh` is the list read after the refusal. */
export class EditGoneError extends Error {
  fresh?: unknown;
  constructor(message: string, fresh?: unknown) {
    super(message);
    this.fresh = fresh;
  }
}

/**
 * One list write of `edit` on `base`, the list as the user saw it. With a
 * version the server checks it (If-Match). With none, a fresh read must
 * equal `base`: that narrows the lost-update window to the read and the
 * write, but cannot close it. A refusal carries a fresh read of the list
 * (`fresh`): an editor takes its next base from it (`refusedEdit`).
 */
export async function writeList<V, K>(target: ListTarget<V, K>, base: Versioned<V, K>, edit: (current: V) => V | null): Promise<WriteAnswer | void> {
  const freshList = async (): Promise<V | undefined> => {
    try {
      return (await target.load()).value;
    } catch {
      return undefined;
    }
  };
  let from = base;
  if (base.version === null) {
    const fresh = await target.load();
    if (!target.same(fresh.value, base.value)) throw new ListChangedError('The list changed', fresh.value);
    from = fresh;
  }
  const next = edit(from.value);
  if (next === null) throw new EditGoneError('The edit no longer applies', (await freshList()) ?? from.value);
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

/**
 * THE three-way merge of a row dialog after a refused save: `origin` is the row that the dialog opened with, `base` the
 * row of a fresh read, `draft` what the dialog would write. A field that only you changed is yours; a field that only
 * the other admin changed keeps their value; a field that both changed to different values is a conflict, and the
 * write replaces the other admin's value only after a tick. A secret shows as a mask, so only its fingerprint says that the server changed it.
 */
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
  for (const path of new Set([...o.keys(), ...b.keys(), ...d.keys()])) {
    const secret = opts.isSecret?.(path) ?? false;
    const draftChanged = !same(d.get(path), o.get(path));
    const serverChanged = !same(b.get(path), o.get(path)) || (secret && (opts.secretsChanged ? opts.secretsChanged.has(path) : o.has(path) || b.has(path)));
    if (!draftChanged) {
      put(path, b.get(path));
      if (serverChanged && (!secret || !same(b.get(path), o.get(path)) || opts.secretsChanged?.has(path))) kept.push(secret ? `${labelOf(path, labels)} (a secret)` : labelOf(path, labels));
    } else {
      put(path, d.get(path));
      if (serverChanged && !same(d.get(path), b.get(path))) conflicts.push({ path, label: secret ? `${labelOf(path, labels)} (a secret)` : labelOf(path, labels) });
    }
  }
  return { merged: merged as R, conflicts, kept };
}

/** What a dialog does after the list refused its save. */
export interface RefusedEdit<R> {
  /** The row as the server has it now: the dialog's next base. Null: the row was removed. */
  row: R | null;
  text: string;
}

/**
 * THE rule of a row dialog after a refused save: its base is the row of a fresh
 * read, never the one it opened with, and the draft stays. `origin` is the row that
 * the dialog opened with (the first one, also after a second refusal). The text names the fields that
 * another admin changed and keeps their value; a field that both changed asks a tick.
 * Null: the refusal says nothing of this row (it is the same on the server, or the dialog
 * adds a new one), so the caller's own sentence stands and the next save works as it is.
 */
export function refusedEdit<R extends { name: string }>(e: unknown, origin: R | null, draft: R, noun: string, opts: MergeOptions = {}): RefusedEdit<R> | null {
  if (origin === null || !(e instanceof ListChangedError || e instanceof EditGoneError) || !Array.isArray(e.fresh)) return null;
  const row = (e.fresh as R[]).find((r) => r.name === origin.name) ?? null;
  if (row === null) return { row: null, text: `The ${noun} ${origin.name} was removed by another admin, so nothing was saved` };
  const m = mergeEdit(origin, row, draft, opts);
  if (m.kept.length === 0 && m.conflicts.length === 0) return null;
  const parts = [`Another admin changed the ${noun} ${origin.name} after you opened this dialog, so nothing was saved`];
  if (m.kept.length > 0) parts.push(`Their change stays: ${m.kept.join(', ')}`);
  if (m.conflicts.length > 0) parts.push(`You both changed: ${m.conflicts.map((c) => c.label).join(', ')}. Tick each one that your value must replace, then save again`);
  else parts.push('Your changes are kept: save again to add them to the stored ' + noun);
  return { row, text: parts.join('. ') };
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
