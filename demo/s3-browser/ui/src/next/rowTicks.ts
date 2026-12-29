import { useState } from 'react';
import { rowTickBase, staleFieldLabel } from '../queries/rowWrites';
import { judgeEdit, tickBase, type EditBase, type MergeOptions, type Tick } from './settingWrite';

const same = (a: unknown, b: unknown) => JSON.stringify(a) === JSON.stringify(b);

/**
 * The ticks of a row dialog, each bound to the base value it was given against (`baseOf`). When the base changes
 * (`baseKey`), a tick whose field moved is dropped, so that field waits for a new tick.
 */
export function useTicks(baseKey: unknown, baseOf: (path: string) => unknown) {
  const [ticks, setTicks] = useState<Tick[]>([]);
  const [key, setKey] = useState(baseKey);
  const holds = (t: Tick) => same(t.base, baseOf(t.path));
  if (key !== baseKey) {
    setKey(baseKey);
    setTicks((ts) => ts.filter(holds));
  }
  const live = ticks.filter(holds);
  const setPaths = (paths: readonly string[]) => setTicks(paths.map((p) => live.find((t) => t.path === p) ?? { path: p, base: baseOf(p) }));
  return { ticks: live, paths: live.map((t) => t.path), setPaths };
}

/** The ticks of an IAM row dialog after a refused save: one per conflicting field of `held` (the base row), and whether Save still waits. */
export function useRowTicks(conflicts: readonly string[] | undefined, held: object | null) {
  const t = useTicks(held, (path) => (held ? rowTickBase(held, path) : undefined));
  const list = (conflicts ?? []).map((path) => ({ path, label: staleFieldLabel(path) }));
  return { list, ticks: t.ticks, ticked: t.paths, setTicked: t.setPaths, waits: list.some((c) => !t.paths.includes(c.path)) };
}

/** The ticks and the judgment of a section row dialog: `edit` null is a new row (nothing to merge). */
export function useEditTicks<R extends { name: string }, K>(edit: EditBase<R, K> | null, draft: R, opts: MergeOptions = {}) {
  const base = edit?.base ?? null;
  const t = useTicks(base, (path) => (base ? tickBase(base, path, opts) : undefined));
  const judged = edit ? judgeEdit(edit, draft, t.ticks, opts) : null;
  return {
    ticks: t.ticks,
    paths: t.paths,
    setPaths: t.setPaths,
    conflicts: judged?.merge?.conflicts ?? [],
    /** The row that a save writes: the draft merged onto the base. */
    merged: judged?.merge?.merged ?? draft,
    waits: judged?.waits ?? false,
    /** The last read failed: Save waits for Read Again. */
    noBase: edit !== null && base === null,
  };
}
