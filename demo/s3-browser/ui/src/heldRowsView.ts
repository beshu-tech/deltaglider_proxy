// Pure words of the kept-aside rows, shared by both interfaces.

/** The banner line, or null when nothing is kept aside. */
export function heldRowsBannerText(count: number): string | null {
  if (count <= 0) return null;
  const what = count === 1 ? '1 change from another node was' : `${count} changes from another node were`;
  return `${what} kept aside because a delete reached ${count === 1 ? 'it' : 'them'} first.`;
}

/** The text above the list in the review dialog. */
export const HELD_ROWS_INTRO =
  'Another node changed these items while this node deleted something they depend on. Restore puts a change back; Discard removes it on every node.';
