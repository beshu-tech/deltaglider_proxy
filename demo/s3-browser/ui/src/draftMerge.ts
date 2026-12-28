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
  /** A first-match list: merged by `mergeOrderedList`, whose result is always a list that one side chose. */
  orderIsLeaf?: boolean;
  /** Client-only fields: never compared, never taken from the server. */
  ignore?: readonly string[];
  /** The comparable form of a field value. */
  canon?(field: string, value: unknown): unknown;
  /** "Bucket r44-b"; `key` null names the fields outside the list. */
  recordLabel(key: string | null, rec: Rec | undefined): string;
  fieldLabel(field: string): string;
  format?(field: string, value: unknown): string;
}

/** A leaf that both sides changed, with its sentence for the review. */
export interface Conflict {
  kind: 'field' | 'record';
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
  /** Use the server values of an ordered list: my list changes that it drops, to redo by hand. */
  notApplied: string[];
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
  readonly notApplied: string[] = [];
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

  sameRecord(a: Rec, b: Rec, except?: string): boolean {
    return this.fields(a, b).every((f) => f === except || this.same(f, a[f], b[f]));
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

  notAppliedLine(key: string, rec: Rec, why: string) {
    this.notApplied.push(`Not applied: ${this.spec.recordLabel(key, rec)} (${why})`);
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

/** The three lists by key; my records match the base by identity when the spec has one. */
function keyedSides<L>(spec: MergeSpec<L>, bl: Rec[], ml: Rec[], sl: Rec[]) {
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
  return { B, M, S };
}

/** The keys of `set` that come before `k` in `list`. */
function before(list: string[], k: string, set: Set<string>): string {
  return list.slice(0, list.indexOf(k)).filter((x) => set.has(x)).sort().join('\u0000');
}

/**
 * THE merge of a first-match list: the result is always a list that one side chose.
 * One side changed the list (set or order): that side's list. Both changed it, or a record
 * is removed on one side and changed on the other: a list conflict. Keep mine = my list, with
 * a conflict line for each server change it undoes; use the server values = the server list,
 * with a not-applied line for each change of mine it drops. The fields of a record merge by key.
 */
function mergeOrderedList<L>(mg: Merger<L>, spec: MergeSpec<L>, prefer: 'mine' | 'server', bl: Rec[], ml: Rec[], sl: Rec[]): { merged: Rec[]; base: Rec[] } {
  const { B, M, S } = keyedSides(spec, bl, ml, sl);
  const [ob, om, os] = [[...B.keys()], [...M.keys()], [...S.keys()]];
  const changed = (k: string, a: Map<string, Rec>, b: Map<string, Rec>) => !mg.sameRecord(a.get(k)!, b.get(k)!);
  // A record removed on one side and changed (or added otherwise) on the other.
  const presence = [...new Set([...ob, ...om, ...os])].some((k) =>
    B.has(k) ? (M.has(k) !== S.has(k) && changed(k, B, M.has(k) ? M : S)) : M.has(k) && S.has(k) && changed(k, M, S),
  );
  const listConflict = presence || (!sameList(om, ob) && !sameList(os, ob) && !sameList(om, os));
  const takeMine = listConflict ? prefer === 'mine' : sameList(os, ob);
  const chosen = takeMine ? om : os;

  // A rename (name-keyed lists only): a record gone from one side and added on it with the same fields.
  const renamedTo = (gone: Map<string, Rec>, added: Map<string, Rec>, other: Map<string, Rec>) => {
    const out = new Map<string, string>();
    if (spec.key) return out;
    for (const [k, b] of B) {
      // Only a record that the other side still holds: a remove on both sides is no rename.
      if (gone.has(k) || !other.has(k)) continue;
      const hit = [...added.keys()].find((a) => !B.has(a) && !other.has(a) && ![...out.values()].includes(a) && mg.sameRecord(added.get(a)!, b, 'name'));
      if (hit) out.set(k, hit);
    }
    return out;
  };
  const serverRenames = renamedTo(S, S, M);
  const myRenames = renamedTo(M, M, S);

  // Moves: a record whose set of predecessors (among the records that both lists hold) changed.
  const bs = new Set(ob.filter((k) => S.has(k)));
  const bm = new Set(ob.filter((k) => M.has(k)));
  const serverMoved = (k: string) => bs.has(k) && before(os, k, bs) !== before(ob, k, bs);
  const kept = (k: string, from: string[], to: string[], set: Set<string>, has: Map<string, Rec>) =>
    has.has(k) && [...set].every((x) => has.has(x)) && before(to, k, set) === before(from, k, set);
  const myMoved = (k: string) => bm.has(k) && before(om, k, bm) !== before(ob, k, bm);
  // A block that both sides added: its place among the blocks that both lists hold is each side's choice.
  const common = new Set(om.filter((k) => S.has(k)));
  const placedOtherwise = (k: string) => before(om, k, common) !== before(os, k, common);

  const merged = new Map<string, Rec>();
  const base = new Map<string, Rec>();
  for (const k of new Set([...om, ...os, ...ob])) {
    const [b, m, s] = [B.get(k), M.get(k), S.get(k)];
    if (b && m && s) {
      const r = mg.record(k, b, m, s);
      merged.set(k, r.merged);
      base.set(k, r.base);
    } else if (m && s) {
      merged.set(k, takeMine ? m : mg.aligned(s, m));
      base.set(k, mg.aligned(s, m));
    } else merged.set(k, (m ?? s)!);
    if (!listConflict) continue;
    if (takeMine) {
      // Each server change that my list undoes, block by block.
      const rename = serverRenames.get(k);
      if (b && m && !s) {
        const edited = changed(k, B, M);
        if (rename) mg.recordConflict(k, m, `renamed on the server to ${rename}, and your apply keeps the old name${edited ? ', with your changes' : ''}`);
        else mg.recordConflict(k, m, edited ? 'removed on the server, and you changed it' : 'removed on the server, and your apply puts it back');
      } else if (b && !m && s && changed(k, B, S)) mg.recordConflict(k, s, 'changed on the server, and you removed it');
      else if (!b && m && s && changed(k, M, S)) mg.recordConflict(k, m, 'added on the server too, with other settings');
      else if (!b && m && s && placedOtherwise(k)) mg.recordConflict(k, m, 'added on the server too, at another place, and your apply moves it');
      else if (!b && !m && s && ![...serverRenames.values()].includes(k)) mg.recordConflict(k, s, 'added on the server, and your apply removes it');
      else if (b && s && serverMoved(k) && !kept(k, os, om, bs, M)) mg.recordConflict(k, s, m ? 'moved on the server, and your apply puts it back' : 'moved on the server, and your apply removes it');
    } else {
      // Each change of mine that the server list drops, to redo by hand.
      const rename = serverRenames.get(k);
      if (b && m && !s && changed(k, B, M)) mg.notAppliedLine(k, m, rename ? `you changed it, and the server renamed it to ${rename}` : 'you changed it, and the server removed it');
      else if (b && !m && s && !myRenames.has(k)) mg.notAppliedLine(k, b, 'you removed it');
      else if (!b && m && s && changed(k, M, S)) mg.notAppliedLine(k, m, 'your settings; the server added it with other settings');
      else if (!b && m && s && placedOtherwise(k)) mg.notAppliedLine(k, m, 'you added it at another place');
      else if (!b && m && !s) {
        const from = [...myRenames].find(([, to]) => to === k)?.[0];
        if (from) mg.notAppliedLine(from, B.get(from)!, `you renamed it to ${k}`);
        else mg.notAppliedLine(k, m, 'you added it');
      } else if (b && m && s && myMoved(k) && !kept(k, om, os, bm, S)) mg.notAppliedLine(k, m, 'you moved it');
    }
  }
  const keepBase = listConflict && prefer === 'mine';
  return {
    merged: chosen.map((k) => merged.get(k)!),
    // Keep mine keeps the old base list, so the next review names the same lines; else the server list.
    base: keepBase ? ob.map((k) => base.get(k) ?? B.get(k)!) : os.map((k) => base.get(k) ?? S.get(k)!),
  };
}

/** A free-order list (bucket rows, rules, destinations): each record merges on its own. */
function mergeList<L>(mg: Merger<L>, spec: MergeSpec<L>, prefer: 'mine' | 'server', bl: Rec[], ml: Rec[], sl: Rec[]): { merged: Rec[]; base: Rec[] } {
  if (spec.orderIsLeaf) return mergeOrderedList(mg, spec, prefer, bl, ml, sl);
  const { B, M, S } = keyedSides(spec, bl, ml, sl);

  const merged = new Map<string, Rec>();
  const base = new Map<string, Rec>();
  for (const k of new Set([...B.keys(), ...M.keys(), ...S.keys()])) {
    const [b, m, s] = [B.get(k), M.get(k), S.get(k)];
    if (b && m && s) {
      const r = mg.record(k, b, m, s);
      merged.set(k, r.merged);
      base.set(k, r.base);
    } else if (b && m) {
      if (mg.sameRecord(m, b)) continue;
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
  return { merged: spec.join(mine, mergedParts), base: spec.join(mine, baseParts), conflicts: mg.conflicts, notApplied: mg.notApplied };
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
