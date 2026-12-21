/**
 * Pure rule-name helper shared by the Lifecycle and Replication payload
 * modules' `emptyRule` factories.
 *
 * React-free (no antd / no hooks) so the unit test can
 * transpile-and-import it directly. Both panels seed a new draft rule with
 * a name (the plain base, then `<base>-<n>`) that no existing rule has.
 */

/**
 * The plain `base` when no rule has it, else the first free `<base>-<n>` from 2.
 */
export function nextUniqueRuleName(
  existing: ReadonlyArray<{ name: string }>,
  base: string
): string {
  const taken = new Set(existing.map((r) => r.name));
  if (!taken.has(base)) return base;
  let n = 2;
  while (taken.has(`${base}-${n}`)) n += 1;
  return `${base}-${n}`;
}
