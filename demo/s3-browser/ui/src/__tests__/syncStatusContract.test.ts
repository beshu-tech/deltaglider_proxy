/** R60-1: the UI type is the server's answer: a field that one side adds or drops fails here. */
import { expect, test } from 'vitest';
import { SYNC_STATUS_SERVER } from '../test/syncStatusFixture';
import type { SyncStatus } from '../syncStatus';

/** The JSON kind of every field of `SyncStatus`; a new field of the type does not compile without its kind. */
const KINDS: Record<keyof SyncStatus, 'number|null' | 'string|null' | 'boolean'> = {
  last_pull_ok_at: 'number|null',
  last_push_ok_at: 'number|null',
  pull_error: 'string|null',
  push_error: 'string|null',
  last_error_at: 'number|null',
  pending_upload: 'boolean',
  base_present: 'boolean',
  iam_mode_conflict: 'string|null',
  healthy: 'boolean',
  sync_generation: 'number|null',
  held_rows: 'number|null',
};

const kindOf = (v: unknown) => (v === null ? 'null' : typeof v);

test.each(['healthy', 'failing'] as const)('the %s answer of the server has exactly the fields and kinds of the UI type', (name) => {
  const answer: Record<string, unknown> = SYNC_STATUS_SERVER[name] as never;
  expect(Object.keys(answer).sort()).toEqual(Object.keys(KINDS).sort());
  for (const [field, kind] of Object.entries(KINDS)) {
    expect(kind.split('|'), `${name}.${field}`).toContain(kindOf(answer[field]));
  }
});

test('the answer is flat: it has no `status` wrapper', () => {
  expect(SYNC_STATUS_SERVER.failing).not.toHaveProperty('status');
});
