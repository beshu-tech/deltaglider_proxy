// The 3-way merge of a staged draft onto a new server read: the truth tables of fields, records and an ordered set.
import { describe, expect, test } from 'vitest';
import { flatSpec, threeWay, type MergeSpec, type Rec } from '../draftMerge';
import { bucketMergeSpec, policyToRow, type BucketPolicyRow } from '../components/bucketPolicyPayload';
import { ruleUid, withRuleUid } from '../ruleUid';

type Flat = { a?: number; b?: number };
const flat = flatSpec<Flat>('System', { a: 'A', b: 'B' });

describe('one field: mine, base, server', () => {
  // [base, mine, server, merged, conflict]
  const rows: Array<[number, number, number, number, boolean]> = [
    [1, 1, 1, 1, false], // nobody changed it
    [1, 1, 2, 2, false], // only the server changed it: the server value
    [1, 2, 1, 2, false], // only I changed it: my value
    [1, 2, 2, 2, false], // both to the same value
    [1, 2, 3, 2, true], // both, to different values: a conflict, mine kept
  ];
  test.each(rows)('base %i, mine %i, server %i → %i (conflict: %s)', (b, m, s, merged, conflict) => {
    const out = threeWay<Flat>({ a: m }, { a: b }, { a: s }, flat);
    expect(out.merged).toEqual({ a: merged });
    expect(out.conflicts.length > 0).toBe(conflict);
  });

  test('a conflict names the server value and mine, and keeps the old base value', () => {
    const out = threeWay<Flat>({ a: 2, b: 1 }, { a: 1, b: 1 }, { a: 3, b: 5 }, flat);
    expect(out.merged).toEqual({ a: 2, b: 5 });
    expect(out.base).toEqual({ a: 1, b: 5 });
    expect(out.conflicts.map((c) => c.text)).toEqual(['System · A: on the server now 3, your value 2']);
    // A cancelled review merges again from that base: the conflict is still there.
    expect(threeWay<Flat>(out.merged, out.base, { a: 3, b: 5 }, flat).conflicts).toHaveLength(1);
  });

  test('prefer server takes the server value of a conflicted field', () => {
    const out = threeWay<Flat>({ a: 2 }, { a: 1 }, { a: 3 }, flat, 'server');
    expect(out.merged).toEqual({ a: 3 });
    expect(out.base).toEqual({ a: 3 });
  });

  test('a field absent on one side is a value like any other', () => {
    expect(threeWay<Flat>({ a: 1 }, { a: 1 }, {}, flat).merged).toEqual({});
    expect(threeWay<Flat>({}, { a: 1 }, { a: 1 }, flat).merged).toEqual({});
  });
});

type Row = { name: string; v: number };
type List = Row[];
const list: MergeSpec<List> = {
  split: (l) => ({ list: l as unknown as Rec[] }),
  join: (_m, p) => (p.list ?? []) as unknown as List,
  recordLabel: (k) => `Item ${k}`,
  fieldLabel: (f) => f,
};
const r = (name: string, v = 1): Row => ({ name, v });

describe('records: present or absent on each side', () => {
  test('B M S: the fields merge', () => {
    expect(threeWay([r('x', 1)], [r('x', 1)], [r('x', 2)], list).merged).toEqual([r('x', 2)]);
  });
  test('B M ¬S, mine untouched: dropped (removed on the server)', () => {
    expect(threeWay([r('x')], [r('x')], [], list).merged).toEqual([]);
  });
  test('B M ¬S, mine edited: a conflict, mine kept', () => {
    const out = threeWay([r('x', 2)], [r('x')], [], list);
    expect(out.merged).toEqual([r('x', 2)]);
    expect(out.conflicts.map((c) => c.text)).toEqual(['Item x: removed on the server, and you changed it']);
  });
  test('B ¬M S, server untouched: dropped (my removal)', () => {
    const out = threeWay([], [r('x')], [r('x')], list);
    expect(out.merged).toEqual([]);
    expect(out.base).toEqual([r('x')]);
  });
  test('B ¬M S, server edited: a conflict', () => {
    const out = threeWay([], [r('x')], [r('x', 2)], list);
    expect(out.merged).toEqual([]);
    expect(out.conflicts).toHaveLength(1);
    expect(threeWay([], [r('x')], [r('x', 2)], list, 'server').merged).toEqual([r('x', 2)]);
  });
  test('¬B M ¬S: my new record stays', () => {
    expect(threeWay([r('x')], [], [], list).merged).toEqual([r('x')]);
  });
  test('¬B ¬M S: a record that only the server added is kept', () => {
    const out = threeWay([r('a')], [r('a')], [r('a'), r('z')], list);
    expect(out.merged).toEqual([r('a'), r('z')]);
    expect(out.conflicts).toEqual([]);
  });
  test('¬B M S, equal: one record, no conflict', () => {
    const out = threeWay([r('z', 3)], [], [r('z', 3)], list);
    expect(out.merged).toEqual([r('z', 3)]);
    expect(out.conflicts).toEqual([]);
  });
  test('¬B M S, different: a conflict (the same name added on both sides)', () => {
    const out = threeWay([r('z', 3)], [], [r('z', 4)], list);
    expect(out.merged).toEqual([r('z', 3)]);
    expect(out.conflicts.map((c) => c.text)).toEqual(['Item z: added on the server too, with other settings']);
    expect(threeWay([r('z', 3)], [], [r('z', 4)], list, 'server').merged).toEqual([r('z', 4)]);
  });
});

describe('an ordered set (first match wins): never a list that neither side chose', () => {
  const ordered: MergeSpec<List> = { ...list, orderIsLeaf: true };
  const keys = (l: List) => l.map((x) => (x.v === 1 ? x.name : `${x.name}${x.v}`));
  type Case = {
    base: List; mine: List; server: List;
    /** Keep mine: the merged list (name, or name+value when the value is not 1) and its conflict lines. */
    keep: [string[], string[]];
    /** Use the server values: the merged list and the not-applied lines. */
    srv: [string[], string[]];
  };
  const CASES: Record<string, Case> = {
    'only the server reordered: the server list': {
      base: [r('a'), r('b')], mine: [r('a'), r('b')], server: [r('b'), r('a')],
      keep: [['b', 'a'], []], srv: [['b', 'a'], []],
    },
    'only I reordered, the server edited a field: my list, the server field': {
      base: [r('a'), r('b')], mine: [r('b'), r('a')], server: [r('a', 2), r('b')],
      keep: [['b', 'a2'], []], srv: [['b', 'a2'], []],
    },
    'reorder plus edit on my side, a field edit on the server: merged per record': {
      base: [r('a'), r('b')], mine: [r('b'), r('a', 2)], server: [r('a'), r('b', 3)],
      keep: [['b3', 'a2'], []], srv: [['b3', 'a2'], []],
    },
    'both reordered other ways, with field edits: each server move is named': {
      base: [r('a'), r('b'), r('c')], mine: [r('b'), r('a', 2), r('c')], server: [r('a'), r('c', 3), r('b')],
      keep: [['b', 'a2', 'c3'], ['Item b: its order against c changed on the server, and your apply puts it back', 'Item c: its order against b changed on the server, and your apply puts it back']],
      srv: [['a2', 'c3', 'b'], ['Not applied: Item b (you changed its order against a)', 'Not applied: Item a (you changed its order against b)']],
    },
    'review R1: I reordered, the server removed x: x is named, never brought back silently': {
      base: [r('x'), r('y'), r('z')], mine: [r('x'), r('z'), r('y')], server: [r('y'), r('z')],
      keep: [['x', 'z', 'y'], ['Item x: removed on the server (or renamed), and your apply puts it back']],
      srv: [['y', 'z'], ['Not applied: Item z (you changed its order against y)', 'Not applied: Item y (you changed its order against z)']],
    },
    'review R1: I added n, the server removed x': {
      base: [r('x'), r('y')], mine: [r('x'), r('y'), r('n')], server: [r('y')],
      keep: [['x', 'y', 'n'], ['Item x: removed on the server (or renamed), and your apply puts it back']],
      srv: [['y'], ['Not applied: Item n (you added it)']],
    },
    'review R1: removes on both sides (I removed y, the server removed x)': {
      base: [r('x'), r('y')], mine: [r('x')], server: [r('y')],
      keep: [['x'], ['Item x: removed on the server (or renamed), and your apply puts it back']],
      srv: [['y'], ['Not applied: Item y (you removed it or renamed it)']],
    },
    'removes on both sides, of other blocks of three': {
      base: [r('a'), r('b'), r('c')], mine: [r('a'), r('c')], server: [r('a'), r('b')],
      keep: [['a', 'c'], ['Item c: removed on the server (or renamed), and your apply puts it back']],
      srv: [['a', 'b'], ['Not applied: Item b (you removed it or renamed it)']],
    },
    'the same remove on both sides: no conflict': {
      base: [r('a'), r('b')], mine: [r('a')], server: [r('a')],
      keep: [['a'], []], srv: [['a'], []],
    },
    'both removed x, I also added n: my list undoes nothing of the server': {
      base: [r('x'), r('y')], mine: [r('y'), r('n')], server: [r('y')],
      keep: [['y', 'n'], []], srv: [['y'], ['Not applied: Item n (you added it)']],
    },
    'review R2: I added n, the server removed b: the server values never put n above deny': {
      base: [r('deny'), r('b')], mine: [r('deny'), r('b'), r('n')], server: [r('deny')],
      keep: [['deny', 'b', 'n'], ['Item b: removed on the server (or renamed), and your apply puts it back']],
      srv: [['deny'], ['Not applied: Item n (you added it)']],
    },
    'review R2: I added n, the server removed b and added z': {
      base: [r('deny'), r('b')], mine: [r('deny'), r('b'), r('n')], server: [r('z', 9), r('deny')],
      keep: [['deny', 'b', 'n'], ['Item b: removed on the server (or renamed), and your apply puts it back', 'Item z: added on the server, and your apply removes it']],
      srv: [['z9', 'deny'], ['Not applied: Item n (you added it)']],
    },
    'review B1: the server removed x and added z, I edited x': {
      base: [r('x'), r('y')], mine: [r('x', 2), r('y')], server: [r('z', 9), r('y')],
      keep: [['x2', 'y'], ['Item x: removed on the server (or renamed), and you changed it', 'Item z: added on the server, and your apply removes it']],
      srv: [['z9', 'y'], ['Not applied: Item x (you changed it, and the server removed or renamed it)']],
    },
    'a server-only add, I reordered: the add is named': {
      base: [r('a'), r('b')], mine: [r('b'), r('a')], server: [r('deny', 9), r('a'), r('b')],
      keep: [['b', 'a'], ['Item deny: added on the server, and your apply removes it']],
      srv: [['deny9', 'a', 'b'], ['Not applied: Item b (you changed its order against a)', 'Not applied: Item a (you changed its order against b)']],
    },
    'a server rename (remove x, add w), I reordered: both named': {
      base: [r('x'), r('y')], mine: [r('y'), r('x')], server: [r('w'), r('y')],
      keep: [['y', 'x'], ['Item x: removed on the server (or renamed), and your apply puts it back', 'Item w: added on the server, and your apply removes it']],
      srv: [['w', 'y'], ['Not applied: Item x (you moved it, and the server removed or renamed it)']],
    },
    'a server rename (remove x, add w), I edited x': {
      base: [r('x'), r('y')], mine: [r('x', 5), r('y')], server: [r('w'), r('y')],
      keep: [['x5', 'y'], ['Item x: removed on the server (or renamed), and you changed it', 'Item w: added on the server, and your apply removes it']],
      srv: [['w', 'y'], ['Not applied: Item x (you changed it, and the server removed or renamed it)']],
    },
    'my rename (remove x, add w), the server added z': {
      base: [r('x'), r('y')], mine: [r('w'), r('y')], server: [r('x'), r('y'), r('z', 9)],
      keep: [['w', 'y'], ['Item z: added on the server, and your apply removes it']],
      srv: [['x', 'y', 'z9'], ['Not applied: Item w (you added it)', 'Not applied: Item x (you removed it or renamed it)']],
    },
    'review R4: both added z with the same fields, at other places': {
      base: [r('deny')], mine: [r('deny'), r('z')], server: [r('z'), r('deny')],
      keep: [['deny', 'z'], ['Item z: added on the server too, at another place, and your apply moves it']],
      srv: [['z', 'deny'], ['Not applied: Item z (you added it at another place)']],
    },
    'review R4: both added z at other places, I added n, the server removed b': {
      base: [r('deny'), r('b')], mine: [r('deny'), r('z'), r('n')], server: [r('z'), r('deny')],
      keep: [['deny', 'z', 'n'], ['Item z: added on the server too, at another place, and your apply moves it']],
      srv: [['z', 'deny'], ['Not applied: Item z (you added it at another place)', 'Not applied: Item n (you added it)']],
    },
    'review N9: the server added nS, I removed bA: no move line when the visible order agrees': {
      base: [r('bA'), r('bB'), r('bC')], mine: [r('bC'), r('bB')], server: [r('bA'), r('nS'), r('bC'), r('bB')],
      keep: [['bC', 'bB'], ['Item nS: added on the server, and your apply removes it']],
      srv: [['bA', 'nS', 'bC', 'bB'], ['Not applied: Item bA (you removed it or renamed it)']],
    },
    'review N9: I moved bC, the server renamed it to nP and moved it: no line names bB, bC is named': {
      base: [r('bA'), r('bB'), r('bC'), r('bD')], mine: [r('bA'), r('bC'), r('bB'), r('bD')], server: [r('bA'), r('bB'), r('bD'), r('nP')],
      keep: [['bA', 'bC', 'bB', 'bD'], ['Item bC: removed on the server (or renamed), and your apply puts it back', 'Item nP: added on the server, and your apply removes it']],
      srv: [['bA', 'bB', 'bD', 'nP'], ['Not applied: Item bC (you moved it, and the server removed or renamed it)']],
    },
    'review B1 (rr4): I renamed deny to deny10, the server moved deny above allow': {
      base: [r('allow'), r('deny'), r('tail')], mine: [r('allow'), r('deny10'), r('tail')], server: [r('deny'), r('allow'), r('tail')],
      keep: [['allow', 'deny10', 'tail'], ['Item deny: moved on the server, and you removed it (or renamed it)']],
      srv: [['deny', 'allow', 'tail'], ['Not applied: Item deny10 (you added it)', 'Not applied: Item deny (you removed it or renamed it)']],
    },
    'review B1 (rr4) mirror: I moved deny above allow, the server renamed it to deny10': {
      base: [r('allow'), r('deny'), r('tail')], mine: [r('deny'), r('allow'), r('tail')], server: [r('allow'), r('deny10'), r('tail')],
      keep: [['deny', 'allow', 'tail'], ['Item deny: removed on the server (or renamed), and your apply puts it back', 'Item deny10: added on the server, and your apply removes it']],
      srv: [['allow', 'deny10', 'tail'], ['Not applied: Item deny (you moved it, and the server removed or renamed it)']],
    },
    'review N10 (rr4): I renamed deny, the server removed it: both removed deny, my new name is my add': {
      base: [r('allow'), r('deny')], mine: [r('allow'), r('deny10')], server: [r('allow')],
      keep: [['allow', 'deny10'], []], srv: [['allow'], ['Not applied: Item deny10 (you added it)']],
    },
    'a server-only add, my set unchanged: the server list': {
      base: [r('a')], mine: [r('a', 2)], server: [r('deny'), r('a')],
      keep: [['deny', 'a2'], []], srv: [['deny', 'a2'], []],
    },
  };
  test.each(Object.entries(CASES))('%s', (_name, c) => {
    const keep = threeWay(c.mine, c.base, c.server, ordered);
    expect([keys(keep.merged), keep.conflicts.map((x) => x.text)]).toEqual(c.keep);
    const srv = threeWay(c.mine, c.base, c.server, ordered, 'server');
    expect([keys(srv.merged), srv.notApplied]).toEqual(c.srv);
    // The base of "use the server values" is the server list: its next review finds no list conflict.
    expect(srv.base.map((x) => x.name)).toEqual(c.server.map((x) => x.name));
    expect(threeWay(srv.merged, srv.base, c.server, ordered).conflicts).toEqual([]);
  });

  test('keep mine keeps the old base list, so the next review names the same lines again', () => {
    const c = CASES['review R1: I added n, the server removed x'];
    const keep = threeWay(c.mine, c.base, c.server, ordered);
    expect(keep.base).toEqual(c.base);
    expect(threeWay(keep.merged, keep.base, c.server, ordered).conflicts).toEqual(keep.conflicts);
  });

  test('random edits on both sides: the list is the list of one side, and every change that it undoes is named', () => {
    let seed = 11;
    // 32-bit LCG (Math.imul keeps every bit; a float product loses the low ones).
    const rnd = (n: number) => ((seed = (Math.imul(seed, 1103515245) + 12345) >>> 0) >>> 16) % n;
    // Independent edits per side; both sides draw new names from one pool, so both may add one block.
    const edit = (from: List): List => {
      const out = from.map((x) => ({ ...x }));
      const has = (n: string) => out.some((x) => x.name === n);
      const fresh = () => ['nP', 'nQ', 'nR'][rnd(3)];
      for (let ops = rnd(4); ops > 0; ops--) {
        const i = rnd(Math.max(out.length, 1));
        switch (rnd(6)) {
          case 0: { const n = fresh(); if (!has(n)) out.splice(rnd(out.length + 1), 0, r(n, 1 + rnd(2))); break; }
          case 1: if (out.length) out.splice(i, 1); break;
          case 2: if (out.length) out.splice(rnd(out.length), 0, ...out.splice(i, 1)); break;
          case 3: { const n = fresh(); if (out.length && !has(n)) out[i] = { ...out[i], name: n }; break; }
          case 4: { const n = fresh(); if (out.length && !has(n)) out[i] = { name: n, v: out[i].v + 1 }; break; }
          default: if (out.length) out[i] = { ...out[i], v: 1 + rnd(3) };
        }
      }
      return out;
    };
    const byName = (l: List) => new Map(l.map((x) => [x.name, x]));
    const pos = (l: List) => new Map(l.map((x, i) => [x.name, i]));
    /** Each change that `side` made against `base` and `got` undoes: the names that one line must mention. */
    const undone = (base: List, side: List, got: List, other: List): string[][] => {
      const [B, X, G, O] = [base, side, got, other].map(byName);
      const out: string[][] = [];
      for (const [k, x] of X) {
        const b = B.get(k);
        if (!b && !G.has(k)) out.push([k]);
        else if (!b && G.get(k)!.v !== x.v) out.push([k]);
        else if (b && b.v !== x.v && (!G.has(k) || (G.get(k)!.v !== x.v && O.get(k)?.v === b.v))) out.push([k]);
      }
      for (const k of B.keys()) if (!X.has(k) && G.has(k)) out.push([k]);
      // A base block that the side moved (a longest common subsequence of base and side order leaves it out) and the result lacks.
      const lcs = (a: string[], b: string[]) => {
        let prev = new Array<number>(b.length + 1).fill(0);
        for (const x of a) {
          const row = [0];
          b.forEach((y, j) => row.push(x === y ? prev[j] + 1 : Math.max(prev[j + 1], row[j])));
          prev = row;
        }
        return prev[b.length];
      };
      const kept = (l: List, skip?: string) => l.map((x) => x.name).filter((k) => B.has(k) && X.has(k) && k !== skip);
      const full = lcs(kept(base), kept(side));
      for (const k of B.keys()) if (X.has(k) && !G.has(k) && lcs(kept(base, k), kept(side, k)) === full) out.push([k]);
      const [pb, px, pg] = [pos(base), pos(side), pos(got)];
      const both = [...X.keys()].filter((k) => G.has(k));
      for (const j of both) for (const k of both) {
        if (!(px.get(j)! < px.get(k)!) || pg.get(j)! < pg.get(k)!) continue;
        const sameAsBase = pb.has(j) && pb.has(k) && pb.get(j)! < pb.get(k)!;
        if (!sameAsBase) out.push([j, k]);
      }
      return out;
    };
    const names = (l: List) => l.map((x) => x.name).join();
    for (let i = 0; i < 5000; i++) {
      const base = ['bA', 'bB', 'bC', 'bD', 'bE'].slice(0, rnd(6)).map((n) => r(n, 1 + rnd(2)));
      const [mine, server] = [edit(base), edit(base)];
      const at = `base ${JSON.stringify(base)} mine ${JSON.stringify(mine)} server ${JSON.stringify(server)}`;
      const keep = threeWay(mine, base, server, ordered);
      const srv = threeWay(mine, base, server, ordered, 'server');
      for (const got of [keep.merged, srv.merged]) expect([names(mine), names(server)], at).toContain(names(got));
      // Keep mine names each server change that it undoes; the server values name each of mine that they drop.
      const mentions = (lines: string[], k: string) => lines.some((t) => t.includes(`Item ${k}:`) || t.includes(`Item ${k} (`) || t.includes(` to ${k}`));
      const keepLines = keep.conflicts.map((c) => c.text);
      for (const ks of undone(base, server, keep.merged, mine)) expect(ks.some((k) => mentions(keepLines, k)), `keep mine, ${ks}: ${at} → ${names(keep.merged)} ${JSON.stringify(keepLines)}`).toBe(true);
      const srvLines = [...srv.notApplied, ...srv.conflicts.map((c) => c.text)];
      for (const ks of undone(base, mine, srv.merged, server)) expect(ks.some((k) => mentions(srvLines, k)), `server values, ${ks}: ${at} → ${names(srv.merged)} ${JSON.stringify(srvLines)}`).toBe(true);
      // No false line: each line names a block of a change that the result really undoes (or a field that both changed).
      const involved = (side: List, got: List, other: List) => {
        const out = new Set(undone(base, side, got, other).flat());
        const [B, X, G] = [base, side, got].map(byName);
        for (const [k, x] of X) if (B.get(k) && B.get(k)!.v !== x.v && G.get(k) && G.get(k)!.v !== x.v) out.add(k);
        return out;
      };
      const named = (t: string) => /^(?:Not applied: )?Item (\w+)/.exec(t)![1];
      const keepInvolved = involved(server, keep.merged, mine);
      for (const t of keepLines) expect(keepInvolved.has(named(t)), `false keep-mine line ${t}: ${at} → ${names(keep.merged)}`).toBe(true);
      const srvInvolved = involved(mine, srv.merged, server);
      for (const t of srv.notApplied) expect(srvInvolved.has(named(t)), `false not-applied line ${t}: ${at} → ${names(srv.merged)}`).toBe(true);
    }
  });
});

describe('identity: uid against the base, name against the server', () => {
  type Rule = { name: string; v: number };
  const rules: MergeSpec<Rule[]> = { ...(list as unknown as MergeSpec<Rule[]>), identity: (x) => ruleUid(x) };
  test('a rule renamed here still matches its base rule', () => {
    const base = [withRuleUid({ name: 'old', v: 1 }, 'u1')];
    const mine = [withRuleUid({ name: 'new', v: 1 }, 'u1')];
    const out = threeWay(mine, base, [{ name: 'old', v: 2 }], rules);
    expect(JSON.parse(JSON.stringify(out.merged))).toEqual([{ name: 'new', v: 2 }]);
    expect(ruleUid(out.merged[0])).toBe('u1');
    expect(ruleUid(out.base[0])).toBe('u1');
  });
});

describe('bucket rows', () => {
  const GiB = 2 ** 30;
  const row = (quota: number, extra: Partial<BucketPolicyRow> = {}) => ({ ...policyToRow('r44-b', { quota_bytes: quota * GiB } as never), ...extra });
  test('bk9: a tab that changed only Compression keeps the quota that another tab set', () => {
    const base = [row(8)];
    const server = [row(9)];
    const mine = [{ ...base[0], compression: true }];
    const out = threeWay(mine, base, server, bucketMergeSpec);
    expect(out.merged[0].quota_bytes).toBe(9 * GiB);
    expect(out.merged[0].compression).toBe(true);
    expect(out.merged[0]._id).toBe(base[0]._id);
    expect(out.conflicts).toEqual([]);
  });
  test('the quota changed on both sides: a conflict in plain words', () => {
    const base = [row(8)];
    const out = threeWay([{ ...base[0], quota_bytes: 7 * GiB }], base, [row(9)], bucketMergeSpec);
    expect(out.conflicts.map((c) => c.text)).toEqual(['Bucket r44-b · Quota: on the server now 9 GiB, your value 7 GiB']);
  });
  test('public prefixes compare by value, not by client id', () => {
    const base = [row(8, { publicMode: 'prefixes', public_prefixes: [{ id: 'a', value: 'pub/' }] })];
    const server = [row(8, { publicMode: 'prefixes', public_prefixes: [{ id: 'b', value: 'pub/' }] })];
    expect(threeWay(base, base, server, bucketMergeSpec).conflicts).toEqual([]);
  });
});
