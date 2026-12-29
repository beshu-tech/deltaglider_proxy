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
const isStringRecord = (v: unknown): v is Record<string, string> => v !== null && typeof v === 'object' && !Array.isArray(v) && Object.values(v).every((x) => typeof x === 'string');

/** What differs between two name-to-text maps, by name only: a value may be a secret. */
function nameDifference(server: Record<string, string>, mine: Record<string, string>): string[] {
  const onlyServer = Object.keys(server).filter((n) => !(n in mine));
  const onlyMine = Object.keys(mine).filter((n) => !(n in server));
  const changed = Object.keys(mine).filter((n) => n in server && server[n] !== mine[n]);
  return [changed.length > 0 && `value changed: ${changed.join(', ')}`, onlyServer.length > 0 && `only on the server: ${onlyServer.join(', ')}`, onlyMine.length > 0 && `only in your draft: ${onlyMine.join(', ')}`].filter((p): p is string => Boolean(p));
}

/** The fields that another admin changed in `held` (what the dialog opened with), by name only. A map such as headers says which names differ from the draft. */
function mergeLines(held: object, server: object, draft: object, labels: Record<string, string>): string[] {
  const [h, s, d] = [held, server, draft] as Array<Record<string, unknown>>;
  const out: string[] = [];
  for (const k of new Set([...Object.keys(h), ...Object.keys(s)])) {
    if (same(h[k], s[k])) continue;
    const label = labels[k] ?? k.charAt(0).toUpperCase() + k.slice(1).replace(/_/g, ' ');
    const parts = isStringRecord(s[k] ?? {}) && isStringRecord(d[k] ?? {}) ? nameDifference((s[k] ?? {}) as Record<string, string>, (d[k] ?? {}) as Record<string, string>) : [];
    out.push(`${label}: ${parts.length > 0 ? parts.join('; ') : 'changed on the server'}`);
  }
  return out;
}

/** What a dialog does after the list refused its save. */
export interface RefusedEdit<R> {
  /** The row as the server has it now: the dialog's next base. Null: the row was removed. */
  row: R | null;
  text: string;
}

/**
 * THE rule of a row dialog after a refused save: its base is the row of a fresh
 * read, never the one it opened with, and the draft stays. The text names the
 * fields that another admin changed. Null: the refusal says nothing of this row
 * (the row is the same on the server, or the dialog adds a new one), so the
 * caller's own sentence stands and the next save works as it is.
 */
export function refusedEdit<R extends { name: string }>(e: unknown, held: R | null, draft: R, noun: string, labels: Record<string, string> = {}): RefusedEdit<R> | null {
  if (held === null || !(e instanceof ListChangedError || e instanceof EditGoneError) || !Array.isArray(e.fresh)) return null;
  const row = (e.fresh as R[]).find((r) => r.name === held.name) ?? null;
  if (row === null) return { row: null, text: `The ${noun} ${held.name} was removed by another admin, so nothing was saved` };
  const lines = mergeLines(held, row, draft, labels);
  if (lines.length === 0) return null;
  return { row, text: `Another admin changed the ${noun} ${held.name} after you opened this dialog, so nothing was saved. ${lines.join('. ')}. Your changes are kept: save again to replace the stored ${noun} with your draft` };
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
