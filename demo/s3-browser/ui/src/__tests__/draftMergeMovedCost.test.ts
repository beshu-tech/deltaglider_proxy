// The moved set of the first-match list merge (re-review 5): the same answer as the per-block LCS
// definition, and a bounded number of steps for the largest list that the server accepts.
import { describe, expect, test } from 'vitest';
import { mergeSteps, movedBlocks, threeWay, type MergeSpec, type Rec } from '../draftMerge';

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

function lcsLength(a: string[], b: string[]): number {
  let prev = new Array<number>(b.length + 1).fill(0);
  for (const x of a) {
    const row = [0];
    b.forEach((y, j) => row.push(x === y ? prev[j] + 1 : Math.max(prev[j + 1], row[j])));
    prev = row;
  }
  return prev[b.length];
}

// The definition before the fix: k moved when an LCS of the orders (cut to the blocks in both) can leave k out.
function movedByDefinition(base: string[], side: string[]): Set<string> {
  const inBoth = (x: string) => base.includes(x) && side.includes(x);
  const run = (keep: (x: string) => boolean) => lcsLength(base.filter(keep), side.filter(keep));
  return new Set(base.filter((k) => inBoth(k) && run((x) => inBoth(x) && x !== k) === run(inBoth)));
}

describe('movedBlocks', () => {
  test('gives the same set as the per-block LCS definition', () => {
    const misses: string[] = [];
    for (const seed of [1, 2, 3, 42, 1337]) {
      const r = rng(seed);
      for (let c = 0; c < 4000; c++) {
        const n = Math.floor(r() * 11);
        const base = Array.from({ length: n }, (_, i) => `b${i}`);
        const side = base.filter(() => r() > 0.25);
        for (let i = side.length - 1; i > 0; i--) {
          if (r() < 0.5) continue;
          const j = Math.floor(r() * (i + 1));
          [side[i], side[j]] = [side[j], side[i]];
        }
        for (let a = Math.floor(r() * 3); a > 0; a--) side.splice(Math.floor(r() * (side.length + 1)), 0, `n${a}`);
        const got = [...movedBlocks(base, side)].sort().join();
        const want = [...movedByDefinition(base, side)].sort().join();
        if (got !== want) misses.push(`${seed}/${c}: [${base}] -> [${side}]: got {${got}}, want {${want}}`);
      }
    }
    expect(misses.slice(0, 5)).toEqual([]);
  });
});

describe('cost of a first-match list merge', () => {
  const N = 1000; // MAX_ADMISSION_BLOCKS in src/admission/spec.rs
  const BOUND = 2 * N * N;
  const list = (names: string[]) => names.map((name) => ({ name, match: 'm', action: 'allow' }));
  const base = Array.from({ length: N }, (_, i) => `b${i}`);
  const removeHalf = base.slice(N / 2);
  const moveFirstToEnd = [...base.slice(1), base[0]];
  const cases: Array<[string, string[], string[], 'mine' | 'server']> = [
    ['I remove 500, the server moves b0; keep mine', removeHalf, moveFirstToEnd, 'mine'],
    ['I remove 500, the server moves b0; use the server values', removeHalf, moveFirstToEnd, 'server'],
    ['the server removes 500, I move b0; keep mine', moveFirstToEnd, removeHalf, 'mine'],
    ['the server removes 500, I move b0; use the server values', moveFirstToEnd, removeHalf, 'server'],
  ];
  test.each(cases)(`%s: at most ${BOUND} steps`, (_t, mine, server, prefer) => {
    mergeSteps.count = 0;
    const r = threeWay(list(mine), list(base), list(server), SPEC, prefer);
    expect(r.conflicts.length + r.notApplied.length).toBeGreaterThan(0);
    expect(mergeSteps.count).toBeGreaterThan(0);
    expect(mergeSteps.count).toBeLessThanOrEqual(BOUND);
  });
});
