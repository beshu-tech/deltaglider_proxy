import { useState } from 'react';
import { judgeEdit, tickBase, type EditBase, type MergeOptions, type Tick } from './settingWrite';

const same = (a: unknown, b: unknown) => JSON.stringify(a) === JSON.stringify(b);

/** The ticks of a row dialog, each bound to its base value (`baseOf`); a new base (`baseKey`) drops a tick whose field moved. */
function useTicks(baseKey: unknown, baseOf: (path: string) => unknown) {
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

/**
 * THE dialog side of a row edit: the ticks, the judgment and Save's wait. `edit` null is a new row (nothing to merge).
 * After a rebase `onShown` gets the row the save writes, so the form shows the other admin's values that the save keeps.
 */
export function useEditTicks<R extends object, K>(edit: EditBase<R, K> | null, draft: R, opts: MergeOptions = {}, onShown?: (row: R) => void) {
  const base = edit?.base ?? null;
  const t = useTicks(base, (path) => (base ? tickBase(base, path, opts) : undefined));
  const [shown, setShown] = useState(edit?.shown ?? null);
  const next = edit?.shown ?? null;
  if (next !== shown) {
    setShown(next);
    if (next) onShown?.(next);
  }
  const judged = edit ? judgeEdit(edit, draft, t.ticks, opts) : null;
  return {
    ticks: t.ticks,
    paths: t.paths,
    setPaths: t.setPaths,
    conflicts: judged?.merge?.conflicts ?? [],
    /** The row that a save writes: the draft merged onto the base. */
    merged: judged?.merge?.merged ?? draft,
    /** Save waits: a conflict with no tick, or no base. */
    waits: (judged?.waits ?? false) || (edit !== null && base === null),
    /** The last read failed: Save waits for Read Again. */
    noBase: edit !== null && base === null,
  };
}
