import { useState } from 'react';
import { staleFieldLabel } from '../queries/rowWrites';

/** The ticks of a row dialog after a refused save: one per conflicting field, and whether Save still waits. */
export function useRowTicks(conflicts: readonly string[] | undefined) {
  const [ticked, setTicked] = useState<string[]>([]);
  const list = (conflicts ?? []).map((path) => ({ path, label: staleFieldLabel(path) }));
  return { list, ticked, setTicked, waits: list.some((c) => !ticked.includes(c.path)) };
}
