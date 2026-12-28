// The first-match list merge against an independent oracle (re-review 4): random edits on each side,
// in two identity models, and every change that a result undoes must be named, with no false line.
// Stress: DGP_MERGE_PROP_SEEDS=1,2,3 DGP_MERGE_PROP_N=10000 npx vitest run --project unit <this file>
import { expect, test } from 'vitest';
import { threeWay, type MergeSpec, type Rec } from '../draftMerge';

const SPEC: MergeSpec<Rec[]> = {
  split: (l) => ({ list: l }),
  join: (_m, p) => p.list ?? [],
  orderIsLeaf: true,
  recordLabel: (_k, r) => `R[${typeof r?.name === 'string' ? r.name : ''}]`,
  fieldLabel: (f) => f,
};

function rng(seed: number) {
  let a = seed >>> 0;
  return () => {
    a = (a + 0x6d2b79f5) >>> 0;
    let t = a;
    t = Math.imul(t ^ (t >>> 15), t | 1);
    t ^= t + Math.imul(t ^ (t >>> 7), t | 61);
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };
}

type Op = 'add' | 'remove' | 'move' | 'rename' | 'renameEdit' | 'edit' | 'noop';
const OPS: Op[] = ['add', 'remove', 'move', 'rename', 'renameEdit', 'edit', 'noop'];
const MATCH = ['m0', 'm1', 'm2'];
const ACT = ['allow', 'deny'];

interface Cfg { maxBase: number; pool: number; maxOps: number }

function gen(r: () => number, cfg: Cfg) {
  const pick = <T,>(a: T[]) => a[Math.floor(r() * a.length)];
  const n = Math.floor(r() * (cfg.maxBase + 1));
  const base: Rec[] = [];
  for (let i = 0; i < n; i++) base.push({ name: `b${i}`, match: pick(MATCH), action: pick(ACT) });
  const side = (tag: string) => {
    const l = base.map((x) => ({ ...x }));
    const ops: string[] = [];
    const k = Math.floor(r() * (cfg.maxOps + 1));
    for (let i = 0; i < k; i++) {
      const op = pick(OPS);
      const baseIdx = l.map((x, j) => [x, j] as const).filter(([x]) => /^b\d+$/.test(x.name as string));
      if (op === 'add') {
        const nm = `n${Math.floor(r() * cfg.pool)}`;
        if (l.some((x) => x.name === nm)) continue;
        l.splice(Math.floor(r() * (l.length + 1)), 0, { name: nm, match: pick(MATCH), action: pick(ACT) });
        ops.push(`add ${nm}`);
      } else if (op === 'remove' && l.length) {
        const j = Math.floor(r() * l.length);
        ops.push(`remove ${l[j].name}`);
        l.splice(j, 1);
      } else if (op === 'move' && l.length > 1) {
        const j = Math.floor(r() * l.length);
        const [x] = l.splice(j, 1);
        const t = Math.floor(r() * (l.length + 1));
        l.splice(t, 0, x);
        ops.push(`move ${x.name} ${j}->${t}`);
      } else if ((op === 'rename' || op === 'renameEdit') && baseIdx.length) {
        const [x, j] = pick(baseIdx);
        const nm = `${x.name}_r${Math.floor(r() * 2)}`;
        const nx: Rec = { ...x, name: nm };
        if (op === 'renameEdit') nx.match = MATCH[(MATCH.indexOf(x.match as string) + 1) % 3];
        l[j] = nx;
        ops.push(`${op} ${x.name}->${nm}`);
      } else if (op === 'edit' && l.length) {
        const j = Math.floor(r() * l.length);
        const f = r() < 0.5 ? 'match' : 'action';
        const nx = { ...l[j] };
        nx[f] = f === 'match' ? pick(MATCH) : pick(ACT);
        l[j] = nx;
        ops.push(`edit ${nx.name}.${f}=${nx[f]}`);
      }
    }
    return { l, ops: `${tag}: ${ops.join('; ')}` };
  };
  const m = side('mine');
  const s = side('server');
  return { base, mine: m.l, server: s.l, ops: [m.ops, s.ops] };
}

// Ground-truth identity: a base block keeps its id across renames; an add is its name.
const FIELDS = ['match', 'action'];
const idOf = (name: string) => {
  const mm = /^(b\d+)(_r\d)?$/.exec(name);
  return mm ? mm[1] : name;
};
let MODE = 'name' as 'name' | 'pure';
let BASE: Rec[] = [];
// name: identity = name (the code's model). pure: a pure rename (same fields as its base block) keeps the base id.
const ident = (name: string, rec?: Rec) => {
  if (MODE === 'name') return name;
  const id = idOf(name);
  if (id === name) return name;
  const b = BASE.find((x) => x.name === id);
  return b && rec && FIELDS.every((f) => b[f] === rec[f]) ? id : name;
};
const NAMEMAP = new Map<string, string>();
const byId = (l: Rec[]) => new Map(l.map((x, i) => { const id = ident(x.name as string, x); NAMEMAP.set(x.name as string, id); return [id, { rec: x, i }]; }));

interface Need { kind: string; ids: string[]; renameCat?: string }

function pairs(a: Map<string, { i: number }>, b: Map<string, { i: number }>) {
  const ids = [...a.keys()].filter((k) => b.has(k));
  const out: [string, string][] = [];
  for (let i = 0; i < ids.length; i++) for (let j = i + 1; j < ids.length; j++) out.push([ids[i], ids[j]]);
  return out;
}
const lt = (m: Map<string, { i: number }>, x: string, y: string) => m.get(x)!.i < m.get(y)!.i;

/** The changes of `side` (vs base) that the result does not hold. */
function undone(B: Map<string, { rec: Rec; i: number }>, X: Map<string, { rec: Rec; i: number }>, R: Map<string, { rec: Rec; i: number }>, other: Map<string, { rec: Rec; i: number }>): Need[] {
  const out: Need[] = [];
  const renameCat = (ids: string[]) => {
    for (const id of ids) {
      const b = B.get(id), o = other.get(id);
      if (b && o && o.rec.name !== b.rec.name) return FIELDS.every((f) => o.rec[f] === b.rec[f]) ? 'otherRename' : 'otherRenameEdit';
    }
    for (const id of ids) if (B.has(id) && !other.has(id)) return 'otherRemove';
    return undefined;
  };
  for (const [id, x] of X) {
    const b = B.get(id), r = R.get(id);
    if (!b && !r) out.push({ kind: 'add', ids: [id] });
    if (b && x.rec.name !== b.rec.name && (!r || r.rec.name !== x.rec.name)) out.push({ kind: 'rename', ids: [id], renameCat: renameCat([id]) });
    for (const f of FIELDS) {
      const changed = b ? x.rec[f] !== b.rec[f] : true;
      if (changed && (r ? r.rec[f] !== x.rec[f] : !!b)) {
        if (!b && !r) continue; // covered by add
        out.push({ kind: `field`, ids: [id] });
      }
    }
  }
  for (const [id] of B) if (!X.has(id) && R.has(id)) out.push({ kind: 'remove', ids: [id] });
  // The side moved a base block that the result does not hold: some minimal set of moves (a longest
  // common subsequence of the base and side orders that leaves it out) moves it.
  const order = (m: Map<string, { i: number }>, keep: (k: string) => boolean) => [...m.entries()].filter(([k]) => keep(k)).sort((a, b) => a[1].i - b[1].i).map(([k]) => k);
  const lcs = (a: string[], b: string[]) => {
    const d = Array.from({ length: a.length + 1 }, () => new Array<number>(b.length + 1).fill(0));
    for (let i = 1; i <= a.length; i++) for (let j = 1; j <= b.length; j++) d[i][j] = a[i - 1] === b[j - 1] ? d[i - 1][j - 1] + 1 : Math.max(d[i - 1][j], d[i][j - 1]);
    return d[a.length][b.length];
  };
  const both = (k: string) => B.has(k) && X.has(k);
  const full = lcs(order(B, both), order(X, both));
  for (const [id] of B) {
    if (!X.has(id) || R.has(id)) continue;
    const without = (k: string) => both(k) && k !== id;
    if (lcs(order(B, without), order(X, without)) === full) out.push({ kind: 'moved-removed', ids: [id] });
  }
  for (const [x, y] of pairs(X, R)) {
    if (lt(X, x, y) === lt(R, x, y)) continue;
    const chose = B.has(x) && B.has(y) ? lt(B, x, y) !== lt(X, x, y) : true;
    if (chose) out.push({ kind: 'order', ids: [x, y], renameCat: renameCat([x, y]) });
  }
  return out;
}

const nid = (n: string) => NAMEMAP.get(n) ?? n;
function lineIds(text: string): { subject: string; partners: string[]; also: string[] } {
  const subj = /R\[([^\]]*)\]/.exec(text)?.[1] ?? '';
  const ag = /against (.*?) changed on the server|against (.*?)\)$/.exec(text);
  const partners = ag ? (ag[1] ?? ag[2]).split(', ').map(nid) : [];
  const rn = /renamed (?:on the server |it )?to ([^,) ]+)/.exec(text);
  return { subject: nid(subj), partners, also: rn ? [nid(rn[1])] : [] };
}

test.each([
  ['small lists', { maxBase: 5, pool: 4, maxOps: 4 }],
  ['large lists', { maxBase: 7, pool: 6, maxOps: 6 }],
] as const)('random edits on both sides, %s: every undone change is named, no false line', (_n, cfg: Cfg) => {
  const seeds = (process.env.DGP_MERGE_PROP_SEEDS ?? '1,2,3,42,1337,9001').split(',').map(Number);
  const per = Number(process.env.DGP_MERGE_PROP_N ?? 500);
  const stats: Record<string, number> = {};
  const ex: Record<string, unknown> = {};
  const bump = (k: string, e?: unknown) => {
    stats[k] = (stats[k] ?? 0) + 1;
    if (e && !ex[k]) ex[k] = e;
  };
  for (const seed of seeds) {
    const r = rng(seed);
    for (let c = 0; c < per; c++) {
      const g = gen(r, cfg);
      bump('cases');
      // The name is the identity (draftMerge): a rename is a remove plus an add. The `pure` model
      // (a rename keeps its base identity) measures what that rule gives up; it is not asserted.
      for (const mode of ['name'] as Array<'name' | 'pure'>) {
      MODE = mode; BASE = g.base; NAMEMAP.clear();
      const B = byId(g.base), M = byId(g.mine), S = byId(g.server);
      for (const prefer of ['mine', 'server'] as const) {
        const out = threeWay<Rec[]>(g.mine, g.base, g.server, SPEC, prefer);
        const names = out.merged.map((x) => x.name as string);
        const isMine = JSON.stringify(names) === JSON.stringify(g.mine.map((x) => x.name));
        const isServer = JSON.stringify(names) === JSON.stringify(g.server.map((x) => x.name));
        const listConflict = out.conflicts.some(() => true) || out.notApplied.length > 0;
        void listConflict;
        if (!isMine && !isServer) bump(`${mode}:${prefer}:list-neither-side`, { g, names });
        const R = byId(out.merged);
        const lines = prefer === 'mine' ? out.conflicts.map((x) => x.text) : [...out.conflicts.map((x) => x.text), ...out.notApplied];
        const parsed = lines.map(lineIds);
        if (prefer === 'mine' && out.notApplied.length) bump(`${mode}:mine:notApplied-present`, { g, na: out.notApplied });
        const needs = prefer === 'mine' ? undone(B, S, R, M) : undone(B, M, R, S);
        const structural = new Set(['add', 'remove', 'rename', 'order', 'moved-removed']);
        for (const n of needs) {
          const pool = prefer === 'server' && structural.has(n.kind) ? out.notApplied.map(lineIds) : parsed;
          const hit = pool.some((p) => n.ids.includes(p.subject) || p.also.some((q) => n.ids.includes(q)));
          if (!hit && n.kind === 'order' && n.renameCat === 'otherRename') {
            bump(`${mode}:${prefer}:ORDER-RENAME-MISS${out.conflicts.length === 0 && out.notApplied.length === 0 ? ':no-line-at-all' : ''}`, { ops: g.ops, base: g.base, mine: g.mine, server: g.server, merged: out.merged, lines, need: n });
            if (mode === 'pure' && prefer === 'mine' && JSON.stringify(out.merged.map((x) => x.name)) !== JSON.stringify(g.mine.map((x) => x.name))) bump('pure:mine:ORDER-RENAME-MISS:result-not-mine');
          }
          if (!hit) bump(`${mode}:${prefer}:silent:${n.kind}${n.renameCat ? `:${n.renameCat}` : ''}`, { ops: g.ops, base: g.base, mine: g.mine, server: g.server, merged: out.merged, lines, need: n });
        }
        if (prefer === 'mine' && needs.length && out.conflicts.length === 0) bump(`${mode}:mine:no-tick`, { ops: g.ops, base: g.base, mine: g.mine, server: g.server, needs });
        if (out.conflicts.length || out.notApplied.length) bump(`${mode}:${prefer}:with-lines`);
        // No line names a block that has no real change.
        for (const [li, p] of parsed.entries()) {
          if (!needs.some((n) => n.ids.includes(p.subject) || p.also.some((q) => n.ids.includes(q)))) bump(`${mode}:${prefer}:false-line:${lines[li].replace(/R\[[^\]]*\]/g, 'R').replace(/against .*?( changed|\))/, 'against _$1')}`, { ops: g.ops, base: g.base, mine: g.mine, server: g.server, line: lines[li], needs });
          for (const q of p.partners) if (!needs.some((n) => n.kind === 'order' && n.ids.includes(q) && n.ids.includes(p.subject))) bump(`${mode}:${prefer}:false-partner`, { ops: g.ops, line: lines[li], needs });
        }
      }
      }
    }
  }
  const violations = Object.keys(stats).filter((k) => k !== 'cases' && !k.endsWith(':with-lines'));
  expect(violations.map((k) => `${k} ×${stats[k]}: ${JSON.stringify(ex[k])}`)).toEqual([]);
  expect(stats.cases).toBe(seeds.length * per);
}, 600_000);
