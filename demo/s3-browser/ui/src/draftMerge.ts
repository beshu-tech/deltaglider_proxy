// The 3-way merge of a staged draft onto a new server read, on two levels: records, then their flat fields. No React.
import { formatDiffValue } from './applyDiff';
import { labelsOf, NESTED_LABELS, type FieldLabels, type PageTitle } from './fieldLabels';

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
  /** The label the page shows for a field; `key` null names the fields outside the list. */
  fieldLabel(field: string, key: string | null, rec: Rec | undefined): string;
  format?(field: string, value: unknown): string;
  /** The whole tail of a conflict line, when naming both values would not say what differs. */
  difference?(field: string, server: unknown, mine: unknown): string | undefined;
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

/** A part of an object value, in words: a string bare, a flag as yes or no, a list joined, an object in brackets. */
function nestedText(v: unknown): string {
  if (v === undefined || v === null) return 'not set';
  if (typeof v === 'boolean') return v ? 'yes' : 'no';
  if (typeof v === 'string' || typeof v === 'number') return String(v);
  if (Array.isArray(v)) return v.length === 0 ? 'none' : v.map(nestedText).join(', ');
  return `(${objectText(v as Rec)})`;
}

function objectText(o: Rec): string {
  const parts = Object.entries(o).filter(([, x]) => x !== undefined);
  return parts.length === 0 ? 'none' : parts.map(([k, x]) => `${labelsOf(NESTED_LABELS)(k)}: ${nestedText(x)}`).join('; ');
}

/** THE text of a value in a conflict line, for every section editor: a scalar or a list of scalars as `formatDiffValue`, an object in words. */
export function formatMergeValue(v: unknown): string {
  return v !== null && typeof v === 'object' && !Array.isArray(v) ? objectText(v as Rec) : Array.isArray(v) && v.some((x) => x !== null && typeof x === 'object') ? nestedText(v) : formatDiffValue(v);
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
    return this.spec.format?.(f, v) ?? formatMergeValue(v);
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
        this.conflicts.push({ kind: 'field', record: key, field: f, text: `${label} · ${this.spec.fieldLabel(f, key, m)}: ${this.spec.difference?.(f, sv, mv) ?? `on the server now ${this.fmt(f, sv)}, your value ${this.fmt(f, mv)}`}` });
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

/** The work of the ordered-list merge: one step per inner-loop turn. The cost test reads it. */
export const mergeSteps = { count: 0 };

/**
 * The base blocks that `side` moved: some longest common subsequence of the two orders leaves them out.
 * Both orders, cut to the blocks they share, hold one set, so an LCS is an increasing run of base positions.
 */
export function movedBlocks(base: string[], side: string[]): Set<string> {
  const pos = new Map(base.map((k, i) => [k, i]));
  const seq = side.filter((k) => pos.has(k));
  const v = seq.map((k) => pos.get(k)!);
  const f = v.map(() => 1); // the longest run that ends at i
  const g = v.map(() => 1); // the longest run that starts at i
  for (let i = 0; i < v.length; i++) for (let j = 0; j < i; j++) {
    mergeSteps.count++;
    if (v[j] < v[i] && f[j] + 1 > f[i]) f[i] = f[j] + 1;
  }
  for (let i = v.length - 1; i >= 0; i--) for (let j = i + 1; j < v.length; j++) {
    mergeSteps.count++;
    if (v[j] > v[i] && g[j] + 1 > g[i]) g[i] = g[j] + 1;
  }
  const longest = f.reduce((a, b) => Math.max(a, b), 0);
  const onLongest = (i: number) => f[i] + g[i] - 1 === longest;
  const atLevel = new Map<number, number>();
  v.forEach((_, i) => {
    if (onLongest(i)) atLevel.set(f[i], (atLevel.get(f[i]) ?? 0) + 1);
  });
  // Every longest run holds block i only when it is on a longest run and alone at its level.
  return new Set(seq.filter((_, i) => !(onLongest(i) && atLevel.get(f[i]) === 1)));
}

/**
 * THE merge of a first-match list: the result is always a list that one side chose.
 * The name is the identity: a rename is a remove of the old name and an add of the new one.
 * One side changed the list (set or order): that side's list. Both changed it, or a record
 * is removed on one side and changed or moved on the other: a list conflict. Keep mine = my list,
 * with a conflict line for each server change it undoes; use the server values = the server list,
 * with a not-applied line for each change of mine it drops. The fields of a record merge by key.
 */
function mergeOrderedList<L>(mg: Merger<L>, spec: MergeSpec<L>, prefer: 'mine' | 'server', bl: Rec[], ml: Rec[], sl: Rec[]): { merged: Rec[]; base: Rec[] } {
  const { B, M, S } = keyedSides(spec, bl, ml, sl);
  const [ob, om, os] = [[...B.keys()], [...M.keys()], [...S.keys()]];
  const changed = (k: string, a: Map<string, Rec>, b: Map<string, Rec>) => !mg.sameRecord(a.get(k)!, b.get(k)!);
  // A side moved base block k when some minimal set of moves moves it (a pair alone cannot tell which block moved).
  const movedBy = new Map<string[], Set<string>>();
  const moved = (k: string, side: string[]) => {
    if (!movedBy.has(side)) movedBy.set(side, movedBlocks(ob, side));
    return movedBy.get(side)!.has(k);
  };
  // A record removed on one side and changed (or added otherwise) on the other. Removed and moved: both lists differ anyway.
  const presence = [...new Set([...ob, ...om, ...os])].some((k) =>
    B.has(k) ? M.has(k) !== S.has(k) && changed(k, B, M.has(k) ? M : S) : M.has(k) && S.has(k) && changed(k, M, S),
  );
  const listConflict = presence || (!sameList(om, ob) && !sameList(os, ob) && !sameList(om, os));
  const takeMine = listConflict ? prefer === 'mine' : sameList(os, ob);
  const chosen = takeMine ? om : os;

  // Order: only a pair of blocks that both lists hold, in another order on each side, is a visible difference.
  // It is the choice of `side` when the base had another order, or no order (a block that both sides added).
  // A base pair names both blocks; a pair with an added block names the added block.
  const orderOf = (l: string[]) => new Map(l.map((k, i) => [k, i]));
  const [pb, pm, ps] = [orderOf(ob), orderOf(om), orderOf(os)];
  const common = om.filter((k) => S.has(k));
  const reordered = (side: Map<string, number>) => {
    const out = new Map<string, string[]>();
    const add = (k: string, j: string) => out.set(k, [...(out.get(k) ?? []), j]);
    for (const [i, j] of common.entries()) for (const k of common.slice(i + 1)) {
      mergeSteps.count++;
      if (pm.get(j)! < pm.get(k)! === ps.get(j)! < ps.get(k)!) continue;
      if (B.has(j) && B.has(k)) {
        if (pb.get(j)! < pb.get(k)! === side.get(j)! < side.get(k)!) continue;
        add(j, k);
        add(k, j);
      } else {
        if (!B.has(j)) add(j, k);
        if (!B.has(k)) add(k, j);
      }
    }
    return out;
  };
  const serverOrder = reordered(ps);
  const myOrder = reordered(pm);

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
      if (b && m && !s) mg.recordConflict(k, m, changed(k, B, M) ? 'removed on the server (or renamed), and you changed it' : 'removed on the server (or renamed), and your apply puts it back');
      else if (b && !m && s && changed(k, B, S)) mg.recordConflict(k, s, 'changed on the server, and you removed it (or renamed it)');
      else if (b && !m && s && moved(k, os)) mg.recordConflict(k, s, 'moved on the server, and you removed it (or renamed it)');
      else if (!b && m && s && changed(k, M, S)) mg.recordConflict(k, m, 'added on the server too, with other settings');
      else if (!b && !m && s) mg.recordConflict(k, s, 'added on the server, and your apply removes it');
      else if (m && s && serverOrder.has(k)) {
        mg.recordConflict(k, m, b ? `its order against ${serverOrder.get(k)!.join(', ')} changed on the server, and your apply puts it back` : 'added on the server too, at another place, and your apply moves it');
      }
    } else {
      // Each change of mine that the server list drops, to redo by hand.
      if (b && m && !s && changed(k, B, M)) mg.notAppliedLine(k, m, 'you changed it, and the server removed or renamed it');
      else if (b && m && !s && moved(k, om)) mg.notAppliedLine(k, m, 'you moved it, and the server removed or renamed it');
      else if (b && !m && s) mg.notAppliedLine(k, b, 'you removed it or renamed it');
      else if (!b && m && s && changed(k, M, S)) mg.notAppliedLine(k, m, 'your settings; the server added it with other settings');
      else if (!b && m && !s) mg.notAppliedLine(k, m, 'you added it');
      else if (m && s && myOrder.has(k)) mg.notAppliedLine(k, m, b ? `you changed its order against ${myOrder.get(k)!.join(', ')}` : 'you added it at another place');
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

/** The spec of a value that is one flat record (a settings card). */
export function flatSpec<L extends object>(recordLabel: PageTitle, labels: FieldLabels, format?: (field: string, value: unknown) => string): MergeSpec<L> {
  return {
    split: (v) => ({ top: v as unknown as Rec }),
    join: (_mine, parts) => (parts.top ?? {}) as unknown as L,
    recordLabel: () => recordLabel,
    fieldLabel: labelsOf(labels),
    format,
  };
}
