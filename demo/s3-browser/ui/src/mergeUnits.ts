// THE fields that merge as one value, by top-level name: two admins' parts of one unit never mix (settingWrite.ts, rowWrites.ts).
const SCOPE = ['bucket', 'prefix', 'include_globs', 'exclude_globs', 'source'];
export const MERGE_UNITS: ReadonlyArray<readonly string[]> = [
  // The object scope of a rule: lifecycle bucket, prefix and filters; replication source and filters.
  SCOPE,
  ['destination'],
  // What a lifecycle rule does with an object, and after how long.
  ['action', 'expire_after'],
  // The objects of an event destination.
  ['select'],
  // The condition of a mapping rule.
  ['match_type', 'match_field', 'match_value'],
];

/** Pairs of field sets where a change by one admin on one side and by the other admin on the other side needs a tick on both (settingWrite.ts). */
export const LINKED_FIELDS: ReadonlyArray<readonly [readonly string[], readonly string[]]> = [
  // What a rule deletes, and where: one admin's delete switch never runs on the scope that the other admin chose.
  [['action', 'expire_after', 'replicate_deletes', 'enabled'], [...SCOPE, 'destination']],
];

/** The unit of a top-level field: its names, or the field alone. */
export const unitOf = (top: string): readonly string[] => MERGE_UNITS.find((u) => u.includes(top)) ?? [top];
