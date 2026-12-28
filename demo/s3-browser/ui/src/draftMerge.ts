// The 3-way merge of a staged draft onto a new server read, on two levels: records, then their flat fields. No React.
import { formatDiffValue } from './applyDiff';

/** One record: flat fields; a nested value is one leaf. */
export type Rec = Record<string, unknown>;

/** A value split into its parts: flat fields outside any list, and one list of records. */
interface Parts {
  top?: Rec;
  list?: Rec[];
}

/** How the merge sees one editor value. */
export interface MergeSpec<L> {
  split(v: L): Parts;
  join(mine: L, parts: Parts): L;
  /** The name of a record: it matches the base to the server. Default: `name`. */
  key?(rec: Rec): string;
  /** A client identity (rule uid): when given, it matches my record to the base. */
  identity?(rec: Rec): string | undefined;
  /** The ordered set of records is one leaf (first-match lists). */
  orderIsLeaf?: boolean;
  /** Client-only fields: never compared, never taken from the server. */
  ignore?: readonly string[];
  /** The comparable form of a field value. */
  canon?(field: string, value: unknown): unknown;
  /** "Bucket r44-b"; `key` null names the fields outside the list. */
  recordLabel(key: string | null, rec: Rec | undefined): string;
  fieldLabel(field: string): string;
  format?(field: string, value: unknown): string;
  /** What the list is, in an order conflict: "the request rules". */
  listLabel?: string;
}

/** A leaf that both sides changed, with its sentence for the review. */
export interface Conflict {
  kind: 'field' | 'record' | 'order';
  /** The record key; null for the fields outside the list. */
  record: string | null;
  field?: string;
  text: string;
}

export interface MergeResult<L> {
  /** The draft on top of the server read. */
  merged: L;
  /** The new base: the server read, except that each conflicted leaf keeps the old base value. */
  base: L;
  conflicts: Conflict[];
}

/** JSON text with sorted keys; an undefined field is no field. */
function canonical(v: unknown): string {
  if (v === undefined) return 'undefined';
  return JSON.stringify(v, (_k, x: unknown) =>
    x && typeof x === 'object' && !Array.isArray(x)
      ? Object.fromEntries(Object.entries(x as Rec).sort(([a], [b]) => (a < b ? -1 : a > b ? 1 : 0)))
      : x,
  );
}

function put(o: Rec, f: string, v: unknown) {
  if (v === undefined) delete o[f];
  else o[f] = v;
}

const nameOf = (rec: Rec) => (typeof rec.name === 'string' ? rec.name : '');

class Merger<L> {
  readonly conflicts: Conflict[] = [];
  constructor(
    private readonly spec: MergeSpec<L>,
    private readonly prefer: 'mine' | 'server',
  ) {}

  private same(f: string, a: unknown, b: unknown): boolean {
    const c = this.spec.canon ?? ((_f: string, v: unknown) => v);
    return canonical(c(f, a)) === canonical(c(f, b));
  }

  private fields(...recs: Rec[]): string[] {
    const ignore = new Set(this.spec.ignore ?? []);
    const out = new Set<string>();
    for (const r of recs) for (const f of Object.keys(r)) if (!ignore.has(f)) out.add(f);
    return [...out];
  }

  sameRecord(a: Rec, b: Rec): boolean {
    return this.fields(a, b).every((f) => this.same(f, a[f], b[f]));
  }

  private fmt(f: string, v: unknown): string {
    return this.spec.format?.(f, v) ?? formatDiffValue(v);
  }

  /** The server record, with my client identity (ignored fields, symbol keys). */
  aligned(s: Rec, m: Rec | undefined): Rec {
    const out: Rec = { ...s };
    if (!m) return out;
    for (const f of this.spec.ignore ?? []) put(out, f, m[f]);
    for (const sym of Object.getOwnPropertySymbols(m)) (out as Record<symbol, unknown>)[sym] = (m as Record<symbol, unknown>)[sym];
    return out;
  }

  record(key: string | null, b: Rec, m: Rec, s: Rec): { merged: Rec; base: Rec } {
    const merged: Rec = { ...m };
    const base = this.aligned(s, m);
    for (const f of this.fields(b, m, s)) {
      const [bv, mv, sv] = [b[f], m[f], s[f]];
      if (this.same(f, mv, bv) || this.same(f, mv, sv)) put(merged, f, sv);
      else if (this.same(f, sv, bv)) continue;
      else {
        const label = this.spec.recordLabel(key, m);
        this.conflicts.push({ kind: 'field', record: key, field: f, text: `${label} · ${this.spec.fieldLabel(f)}: on the server now ${this.fmt(f, sv)}, your value ${this.fmt(f, mv)}` });
        if (this.prefer === 'mine') put(base, f, bv);
        else put(merged, f, sv);
      }
    }
    return { merged, base };
  }

  recordConflict(key: string, rec: Rec, text: string) {
    this.conflicts.push({ kind: 'record', record: key, text: `${this.spec.recordLabel(key, rec)}: ${text}` });
  }
}

/** Records by key, in order. My records match the base by identity when the spec has one. */
function keyed(recs: Rec[], keyOf: (r: Rec) => string): Map<string, Rec> {
  const out = new Map<string, Rec>();
  recs.forEach((r, i) => {
    let k = keyOf(r);
    // A second record with one name (a draft) is its own record.
    if (out.has(k)) k = `${k}#${i}`;
    out.set(k, r);
  });
  return out;
}

function sameList(a: string[], b: string[]): boolean {
  return a.length === b.length && a.every((x, i) => x === b[i]);
}

/** `order` plus each `mine` key that `keep` picks, placed after the key before it in `mine`. */
function withMineOnly(order: string[], mine: string[], keep: (k: string) => boolean): string[] {
  const out = [...order];
  mine.forEach((k, i) => {
    if (!keep(k)) return;
    const after = i === 0 ? -1 : out.indexOf(mine[i - 1]);
    out.splice(after + 1, 0, k);
  });
  return out;
}

function mergeList<L>(mg: Merger<L>, spec: MergeSpec<L>, prefer: 'mine' | 'server', bl: Rec[], ml: Rec[], sl: Rec[]): { merged: Rec[]; base: Rec[] } {
  const keyOf = spec.key ?? nameOf;
  const B = keyed(bl, keyOf);
  const S = keyed(sl, keyOf);
  const byIdentity = new Map<string, string>();
  if (spec.identity) for (const [k, r] of B) {
    const id = spec.identity(r);
    if (id) byIdentity.set(id, k);
  }
  const M = keyed(ml, (r) => {
    const id = spec.identity?.(r);
    return (id && byIdentity.get(id)) || keyOf(r);
  });

  const merged = new Map<string, Rec>();
  const base = new Map<string, Rec>();
  // Presence conflicts: for an ordered set they make the whole set one conflict.
  let presence = false;
  for (const k of new Set([...B.keys(), ...M.keys(), ...S.keys()])) {
    const [b, m, s] = [B.get(k), M.get(k), S.get(k)];
    if (b && m && s) {
      const r = mg.record(k, b, m, s);
      merged.set(k, r.merged);
      base.set(k, r.base);
    } else if (b && m) {
      if (mg.sameRecord(m, b)) continue;
      presence = true;
      mg.recordConflict(k, m, 'removed on the server, and you changed it');
      if (prefer === 'mine') {
        merged.set(k, m);
        base.set(k, b);
      }
    } else if (b && s) {
      if (mg.sameRecord(s, b)) {
        base.set(k, s);
        continue;
      }
      presence = true;
      mg.recordConflict(k, s, 'changed on the server, and you removed it');
      if (prefer === 'mine') base.set(k, b);
      else {
        merged.set(k, s);
        base.set(k, s);
      }
    } else if (m && s) {
      if (mg.sameRecord(m, s)) {
        merged.set(k, mg.aligned(s, m));
        base.set(k, mg.aligned(s, m));
        continue;
      }
      presence = true;
      mg.recordConflict(k, m, 'added on the server too, with other settings');
      if (prefer === 'mine') merged.set(k, m);
      else {
        merged.set(k, s);
        base.set(k, s);
      }
    } else if (m) merged.set(k, m);
    else if (s) {
      merged.set(k, s);
      base.set(k, s);
    }
  }

  if (spec.orderIsLeaf) {
    const [ob, om, os] = [[...B.keys()], [...M.keys()], [...S.keys()]];
    const orderConflict = presence || (!sameList(om, ob) && !sameList(os, ob) && !sameList(om, os));
    let chosen = orderConflict ? (prefer === 'mine' ? om : os) : sameList(om, ob) ? os : om;
    if (orderConflict) {
      mg.conflicts.push({ kind: 'order', record: null, text: `The list and order of ${spec.listLabel ?? 'the records'}: changed on the server and here` });
      // No record leaves the list unnamed: a server-only record that my order drops gets its own line.
      if (prefer === 'mine') for (const k of os) if (!B.has(k) && !M.has(k)) mg.recordConflict(k, S.get(k)!, 'added on the server, and your apply removes it');
      // The server order keeps the records that only I added, each after its neighbour in my order.
      if (prefer === 'server') chosen = withMineOnly(os, om, (k) => !B.has(k) && !S.has(k));
    }
    const baseOrder = orderConflict && prefer === 'mine' ? ob : os;
    const from = (k: string, primary: Map<string, Rec>) => primary.get(k) ?? merged.get(k) ?? M.get(k) ?? S.get(k) ?? B.get(k)!;
    return {
      merged: chosen.map((k) => merged.get(k) ?? M.get(k) ?? S.get(k)!),
      base: baseOrder.map((k) => from(k, base)),
    };
  }
  const order = (first: Iterable<string>, ...rest: Iterable<string>[]) => {
    const out: string[] = [];
    for (const list of [first, ...rest]) for (const k of list) if (!out.includes(k)) out.push(k);
    return out;
  };
  const mergedKeys = order(M.keys(), S.keys()).filter((k) => merged.has(k));
  const baseKeys = order(mergedKeys, S.keys(), B.keys()).filter((k) => base.has(k));
  return { merged: mergedKeys.map((k) => merged.get(k)!), base: baseKeys.map((k) => base.get(k)!) };
}

/**
 * Merges my draft (`mine`, staged on `base`) onto `server`. A leaf that I did
 * not change takes the server value; a leaf that both sides changed is a
 * conflict, and `prefer` decides the merged value.
 */
export function threeWay<L>(mine: L, base: L, server: L, spec: MergeSpec<L>, prefer: 'mine' | 'server' = 'mine'): MergeResult<L> {
  const mg = new Merger(spec, prefer);
  const [b, m, s] = [spec.split(base), spec.split(mine), spec.split(server)];
  const mergedParts: Parts = {};
  const baseParts: Parts = {};
  if (m.top || s.top) {
    const r = mg.record(null, b.top ?? {}, m.top ?? {}, s.top ?? {});
    mergedParts.top = r.merged;
    baseParts.top = r.base;
  }
  if (m.list || s.list) {
    const r = mergeList(mg, spec, prefer, b.list ?? [], m.list ?? [], s.list ?? []);
    mergedParts.list = r.merged;
    baseParts.list = r.base;
  }
  return { merged: spec.join(mine, mergedParts), base: spec.join(mine, baseParts), conflicts: mg.conflicts };
}

/** A config key in words: `cache_size_mb` → "Cache size mb". */
export function keyWords(field: string): string {
  const t = field.replace(/_/g, ' ');
  return t.charAt(0).toUpperCase() + t.slice(1);
}

/** The spec of a value that is one flat record (a settings card). */
export function flatSpec<L extends object>(recordLabel: string, fieldLabel: (field: string) => string = keyWords, format?: (field: string, value: unknown) => string): MergeSpec<L> {
  return {
    split: (v) => ({ top: v as unknown as Rec }),
    join: (_mine, parts) => (parts.top ?? {}) as unknown as L,
    recordLabel: () => recordLabel,
    fieldLabel,
    format,
  };
}
