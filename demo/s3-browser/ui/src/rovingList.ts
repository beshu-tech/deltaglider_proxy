const PAGE_STEP = 10;

/** The index a list key moves to from row `at` of `count` rows (arrows, Page Up/Down, Home, End), or null for any other key. One tab stop for a list of rows: both Logs views use it. */
export function rovingTarget(key: string, at: number, count: number): number | null {
  const to = ({ ArrowDown: at + 1, ArrowUp: at - 1, PageDown: at + PAGE_STEP, PageUp: at - PAGE_STEP, Home: 0, End: count - 1 } as Record<string, number | undefined>)[key];
  return to === undefined || count === 0 ? null : Math.min(Math.max(to, 0), count - 1);
}
