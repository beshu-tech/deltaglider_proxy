// THE fields that merge as one value, by top-level name: two admins' parts of one unit never mix (settingWrite.ts, rowWrites.ts).
export const MERGE_UNITS: ReadonlyArray<readonly string[]> = [
  // The object scope of a rule: lifecycle bucket, prefix and filters; replication source and filters.
  ['bucket', 'prefix', 'include_globs', 'exclude_globs', 'source'],
  ['destination'],
  // The objects of an event destination.
  ['select'],
  // The condition of a mapping rule.
  ['match_type', 'match_field', 'match_value'],
];

/** The unit of a top-level field: its names, or the field alone. */
export const unitOf = (top: string): readonly string[] => MERGE_UNITS.find((u) => u.includes(top)) ?? [top];
