import { useState, type Dispatch, type SetStateAction } from 'react';
import { judgeEdit, tickBase, type EditBase, type MergeOptions, type RowForm, type Tick } from './settingWrite';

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

/** The ticks, the judgment and Save's wait of a row edit; after a rebase `onShown` gets the row the save writes. */
function useEditTicks<R extends object, K>(edit: EditBase<R, K> | null, draft: R, opts: MergeOptions, onShown: (row: R) => void) {
  const base = edit?.base ?? null;
  const t = useTicks(base, (path) => (base ? tickBase(base, path, opts) : undefined));
  const [shown, setShown] = useState(edit?.shown ?? null);
  const next = edit?.shown ?? null;
  if (next !== shown) {
    setShown(next);
    if (next) onShown(next);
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


/** THE form of a row dialog: the draft is a change of the base you saw, and a rebase shows the row the next save writes. */
export function useRowForm<R extends object, F, K>(edit: EditBase<R, K> | null, binding: RowForm<R, F>, start: R | null = null) {
  const from = edit?.from ?? start;
  const [form, setForm] = useState<F>(() => binding.formOf(from));
  const draft = binding.rowOf(form, from);
  const ticks = useEditTicks(edit, draft, binding.merge ?? {}, (row) => setForm((f) => binding.formOf(row, f)));
  return { form, setForm: setForm as Dispatch<SetStateAction<F>>, draft, ticks };
}
