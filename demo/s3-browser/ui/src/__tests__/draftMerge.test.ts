// The 3-way merge of a staged draft onto a new server read: the truth tables of fields, records and an ordered set.
import { describe, expect, test } from 'vitest';
import { flatSpec, threeWay, type MergeSpec, type Rec } from '../draftMerge';
import { bucketMergeSpec, policyToRow, type BucketPolicyRow } from '../components/bucketPolicyPayload';
import { ruleUid, withRuleUid } from '../ruleUid';

type Flat = { a?: number; b?: number };
const flat = flatSpec<Flat>('Card');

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
    expect(out.conflicts.map((c) => c.text)).toEqual(['Card · A: on the server now 3, your value 2']);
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
      keep: [['b', 'a2', 'c3'], ['Item b: moved on the server, and your apply puts it back', 'Item c: moved on the server, and your apply puts it back']],
      srv: [['a2', 'c3', 'b'], ['Not applied: Item b (you moved it)', 'Not applied: Item a (you moved it)']],
    },
    'review R1: I reordered, the server removed x: x is named, never brought back silently': {
      base: [r('x'), r('y'), r('z')], mine: [r('x'), r('z'), r('y')], server: [r('y'), r('z')],
      keep: [['x', 'z', 'y'], ['Item x: removed on the server, and your apply puts it back']],
      srv: [['y', 'z'], ['Not applied: Item z (you moved it)', 'Not applied: Item y (you moved it)']],
    },
    'review R1: I added n, the server removed x': {
      base: [r('x'), r('y')], mine: [r('x'), r('y'), r('n')], server: [r('y')],
      keep: [['x', 'y', 'n'], ['Item x: removed on the server, and your apply puts it back']],
      srv: [['y'], ['Not applied: Item n (you added it)']],
    },
    'review R1: removes on both sides (I removed y, the server removed x)': {
      base: [r('x'), r('y')], mine: [r('x')], server: [r('y')],
      keep: [['x'], ['Item x: removed on the server, and your apply puts it back']],
      srv: [['y'], ['Not applied: Item y (you removed it)']],
    },
    'removes on both sides, of other blocks of three': {
      base: [r('a'), r('b'), r('c')], mine: [r('a'), r('c')], server: [r('a'), r('b')],
      keep: [['a', 'c'], ['Item c: removed on the server, and your apply puts it back']],
      srv: [['a', 'b'], ['Not applied: Item b (you removed it)']],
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
      keep: [['deny', 'b', 'n'], ['Item b: removed on the server, and your apply puts it back']],
      srv: [['deny'], ['Not applied: Item n (you added it)']],
    },
    'review R2: I added n, the server removed b and added z': {
      base: [r('deny'), r('b')], mine: [r('deny'), r('b'), r('n')], server: [r('z', 9), r('deny')],
      keep: [['deny', 'b', 'n'], ['Item b: removed on the server, and your apply puts it back', 'Item z: added on the server, and your apply removes it']],
      srv: [['z9', 'deny'], ['Not applied: Item n (you added it)']],
    },
    'review B1: the server removed x and added z, I edited x': {
      base: [r('x'), r('y')], mine: [r('x', 2), r('y')], server: [r('z', 9), r('y')],
      keep: [['x2', 'y'], ['Item x: removed on the server, and you changed it', 'Item z: added on the server, and your apply removes it']],
      srv: [['z9', 'y'], ['Not applied: Item x (you changed it, and the server removed it)']],
    },
    'a server-only add, I reordered: the add is named': {
      base: [r('a'), r('b')], mine: [r('b'), r('a')], server: [r('deny', 9), r('a'), r('b')],
      keep: [['b', 'a'], ['Item deny: added on the server, and your apply removes it']],
      srv: [['deny9', 'a', 'b'], ['Not applied: Item b (you moved it)', 'Not applied: Item a (you moved it)']],
    },
    'a server rename, I reordered: one rename line': {
      base: [r('x'), r('y')], mine: [r('y'), r('x')], server: [r('w'), r('y')],
      keep: [['y', 'x'], ['Item x: renamed on the server to w, and your apply keeps the old name']],
      srv: [['w', 'y'], ['Not applied: Item y (you moved it)']],
    },
    'a server rename, I edited the block': {
      base: [r('x'), r('y')], mine: [r('x', 5), r('y')], server: [r('w'), r('y')],
      keep: [['x5', 'y'], ['Item x: renamed on the server to w, and your apply keeps the old name, with your changes']],
      srv: [['w', 'y'], ['Not applied: Item x (you changed it, and the server renamed it to w)']],
    },
    'my rename, the server added z': {
      base: [r('x'), r('y')], mine: [r('w'), r('y')], server: [r('x'), r('y'), r('z', 9)],
      keep: [['w', 'y'], ['Item z: added on the server, and your apply removes it']],
      srv: [['x', 'y', 'z9'], ['Not applied: Item x (you renamed it to w)']],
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

  test('every merged list is one that a side chose (random lists)', () => {
    let seed = 7;
    const rnd = (n: number) => ((seed = (seed * 1103515245 + 12345) % 2 ** 31) % n);
    const pick = (from: string[]) => {
      const out = from.filter(() => rnd(3) > 0);
      for (let i = out.length - 1; i > 0; i--) {
        const j = rnd(i + 1);
        [out[i], out[j]] = [out[j], out[i]];
      }
      if (rnd(2)) out.splice(rnd(out.length + 1), 0, ['n', 'p', 'q'][rnd(3)]);
      return [...new Set(out)];
    };
    for (let i = 0; i < 2000; i++) {
      const ob = pick(['a', 'b', 'c', 'd']);
      const [om, os] = [pick(ob), pick(ob)];
      const [b, m, s] = [ob, om, os].map((l) => l.map((k) => r(k)));
      const names = (l: List) => l.map((x) => x.name);
      for (const prefer of ['mine', 'server'] as const) {
        const got = names(threeWay(m, b, s, ordered, prefer).merged);
        expect([om, os].some((l) => l.join() === got.join()), `${ob}|${om}|${os}|${prefer}: ${got}`).toBe(true);
      }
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
