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
  // A mapping rule: who it matches, from which provider, and the group it gives.
  ['provider_id', 'match_type', 'match_field', 'match_value', 'group_id'],
  // Where a destination sends events and with which credentials: a secret never goes to a receiver the other admin chose.
  ['type', 'url', 'channel', 'bot_token', 'headers'],
  // A permission rule: two edits of one rule need a tick.
  ['effect', 'actions', 'resources', 'conditions'],
  // The keys of an S3 backend and where they go: a key never goes with the other admin's secret or endpoint.
  ['endpoint', 'access_key_id', 'secret_access_key'],
  // Who a sign-in provider trusts: its issuer, its client and their network settings.
  ['issuer_url', 'client_id', 'client_secret', 'extra_config'],
];

/** Pairs of field sets where a change by one admin on one side and by the other admin on the other side needs a tick on both (settingWrite.ts). */
export const LINKED_FIELDS: ReadonlyArray<readonly [readonly string[], readonly string[]]> = [
  // What a rule deletes, and where: one admin's delete switch never runs on the scope that the other admin chose.
  [['action', 'expire_after', 'replicate_deletes', 'conflict', 'enabled'], [...SCOPE, 'destination', 'match']],
  // Which events of which objects a destination sends, and where it sends them.
  [['select', 'events'], ['type', 'url', 'channel', 'bot_token', 'enabled']],
  // A destination that one admin turns on never sends to a receiver that the other admin chose.
  [['enabled'], ['type', 'url', 'channel', 'bot_token', 'headers']],
  // A provider that one admin turns on never trusts an issuer that the other admin chose.
  [['enabled'], ['issuer_url', 'client_id', 'client_secret', 'extra_config']],
  // A group's rule never goes to members that the other admin chose.
  [['effect', 'actions', 'resources', 'conditions'], ['member_ids']],
];

/** Object fields that merge as one value, never by inner name: a request rule's condition and answer, a permission's conditions. */
export const WHOLE_FIELDS: readonly string[] = ['match', 'action', 'conditions'];

/** The unit of a top-level field: its names, or the field alone. */
export const unitOf = (top: string): readonly string[] => MERGE_UNITS.find((u) => u.includes(top)) ?? [top];
