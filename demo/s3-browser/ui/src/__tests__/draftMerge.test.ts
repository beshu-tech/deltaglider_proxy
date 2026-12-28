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

describe('an ordered set (first match wins)', () => {
  const ordered: MergeSpec<List> = { ...list, orderIsLeaf: true, listLabel: 'the rules' };
  test('only the server changed the order: the server order', () => {
    expect(threeWay([r('a'), r('b')], [r('a'), r('b')], [r('b'), r('a')], ordered).merged).toEqual([r('b'), r('a')]);
  });
  test('only I changed the order: my order, with the server fields', () => {
    expect(threeWay([r('b'), r('a')], [r('a'), r('b')], [r('a', 2), r('b')], ordered).merged).toEqual([r('b'), r('a', 2)]);
  });
  test('both changed the set: one conflict, and no server block takes a place in my order', () => {
    const out = threeWay([r('b'), r('a')], [r('a'), r('b')], [r('deny'), r('a'), r('b')], ordered);
    expect(out.merged).toEqual([r('b'), r('a')]);
    expect(out.conflicts.map((c) => c.text)).toEqual([
      'The list and order of the rules: changed on the server and here',
      'Item deny: added on the server, and your apply removes it',
    ]);
    expect(out.base).toEqual([r('a'), r('b')]);
    expect(threeWay([r('b'), r('a')], [r('a'), r('b')], [r('deny'), r('a'), r('b')], ordered, 'server').merged).toEqual([r('deny'), r('a'), r('b')]);
  });
  test('review B1: the server removed x and added z, I edited x: z is named, never dropped silently', () => {
    const base = [r('x'), r('y')];
    const mine = [r('x', 2), r('y')];
    const server = [r('z'), r('y')];
    const out = threeWay(mine, base, server, ordered);
    expect(out.conflicts.map((c) => c.text)).toEqual([
      'Item x: removed on the server, and you changed it',
      'The list and order of the rules: changed on the server and here',
      'Item z: added on the server, and your apply removes it',
    ]);
    expect(out.merged).toEqual([r('x', 2), r('y')]);
    expect(out.base).toEqual(base);
    expect(threeWay(mine, base, server, ordered, 'server').merged).toEqual([r('z'), r('y')]);
  });
  test('the server values keep a record that only I added, after its neighbour in my order', () => {
    const out = threeWay([r('a'), r('n')], [r('a')], [r('b'), r('a')], ordered, 'server');
    expect(out.merged).toEqual([r('b'), r('a'), r('n')]);
  });
  test('a block added only on the server, with my set unchanged: the server set', () => {
    expect(threeWay([r('a', 2)], [r('a')], [r('deny'), r('a')], ordered).merged).toEqual([r('deny'), r('a', 2)]);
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
