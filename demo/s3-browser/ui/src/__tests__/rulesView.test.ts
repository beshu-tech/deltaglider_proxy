import { describe, expect, test } from 'vitest';
import type { LifecycleRuleConfig, ReplicationRuleConfig } from '../adminApi';
import {
  carryUnknown,
  deleteRuleText,
  duplicateOf,
  effectiveTick,
  lastRunText,
  lifecycleEffect,
  lifecycleErrors,
  lifecycleFormOf,
  lifecycleRuleOf,
  nextRunLine,
  pauseText,
  previewEffect,
  replicationEffect,
  replicationErrors,
  replicationFormOf,
  replicationRuleOf,
  replicationRunAsk,
  ruleState,
  runBlock,
  runLabel,
  stopText,
  switchOnEffect,
  withRule,
  type RuleContext,
} from '../next/rulesView';

const NOW = 1_700_000_000_000;
const repl = (over: Partial<ReplicationRuleConfig> = {}): ReplicationRuleConfig => ({
  name: 'r1',
  enabled: true,
  source: { bucket: 'src', prefix: '' },
  destination: { bucket: 'dst', prefix: '' },
  interval: '24h',
  batch_size: 100,
  replicate_deletes: false,
  conflict: 'newer-wins',
  include_globs: [],
  exclude_globs: [],
  ...over,
});
const lc = (over: Partial<LifecycleRuleConfig> = {}): LifecycleRuleConfig => ({
  name: 'l1',
  enabled: true,
  bucket: 'logs',
  prefix: '',
  action: 'delete',
  expire_after: '30d',
  include_globs: [],
  exclude_globs: [],
  batch_size: 100,
  ...over,
});
const ctx = (over: Partial<RuleContext> = {}): RuleContext => ({ on: true, tick: '30s', row: null, now: NOW, encrypts: () => null, ...over });
const text = (lines: string[]) => lines.join('\n');

describe('rulesView: replication effects (server facts in each row)', () => {
  // [name, held, next, ctx, destructive, must contain, must not contain]
  const table: Array<[string, ReplicationRuleConfig | null, ReplicationRuleConfig, RuleContext, boolean, string[], string[]]> = [
    ['a new copy-only rule asks nothing', null, repl(), ctx(), false, [], []],
    // walk.rs:1335-1372: any destination-only key in scope goes, whoever wrote it.
    ['a new rule with deletes: who, how many unknown (no dry run), no restore', null, repl({ replicate_deletes: true }), ctx(), true, ['not in bucket src, also objects that other tools wrote there', 'not known: the proxy has no dry run', 'cannot be restored'], []],
    // A new rule has no row: next_due = now (rules.rs:109-120), so it runs at the first tick.
    ['a new destructive rule runs at the next tick', null, repl({ replicate_deletes: true }), ctx({ tick: '45s' }), true, ['It runs at the next check, within 45s'], []],
    // Event deletes (event_consumer.rs:283-290).
    ['deletes also follow source deletes', null, repl({ replicate_deletes: true }), ctx(), true, ['A delete on the source also deletes its copy'], []],
    // Editing does not make a rule due (rules.rs:109-120: INSERT OR IGNORE).
    ['turning deletes on: saving starts no run, the next due time shows', repl(), repl({ replicate_deletes: true }), ctx({ row: { next_due_at: NOW / 1000 + 3600, status: 'completed' } }), true, ['Saving does not start a run: its next run is in about 60 min'], []],
    ['a rename of a deleting rule: history removed', repl({ replicate_deletes: true }), repl({ name: 'r2', replicate_deletes: true }), ctx(), false, ['The run history of r1 is removed'], ['cannot be restored']],
    ['batch size only: nothing to say', repl({ replicate_deletes: true }), repl({ batch_size: 50, replicate_deletes: true }), ctx(), false, [], []],
    // planner.rs:275-309: content-diff overwrites a newer destination object.
    ['to content-diff: overwrite of newer objects', repl(), repl({ conflict: 'content-diff' }), ctx(), true, ['also when the destination object is newer'], []],
    // transfer.rs:645-653: plaintext on a destination that does not encrypt.
    ['encrypted to unencrypted', null, repl(), ctx({ encrypts: (b) => b === 'src' }), true, ['stored unencrypted'], []],
    ['encryption not known: no claim', null, repl(), ctx({ encrypts: () => null }), false, [], ['unencrypted']],
    ['destination encryption not known: no claim', null, repl(), ctx({ encrypts: (b) => (b === 'src' ? true : null) }), false, [], ['unencrypted']],
    // A renamed rule has no row, so it is due at once (rules.rs:109-120).
    ['a rename that turns deletes on runs at the next check', repl(), repl({ name: 'r2', replicate_deletes: true }), ctx({ row: { next_due_at: NOW / 1000 + 3600, status: 'completed' } }), true, ['It runs at the next check'], ['Saving does not start']],
    // Rule delete never touches the destination; a moved destination leaves the old copies.
    ['a new destination: old copies stay', repl(), repl({ destination: { bucket: 'other', prefix: '' } }), ctx(), false, ['The copies in bucket dst stay there'], []],
    // Section off: scheduler, consumer and run-now stop (replication.rs:57-61).
    ['replication off: no run until on', null, repl({ replicate_deletes: true }), ctx({ on: false }), true, ['Replication is off'], ['within']],
    // Run Once ignores the rule switch (replication.rs:62-66); the scheduler does not.
    ['a rule saved off runs only by Run Once', null, repl({ enabled: false, replicate_deletes: true }), ctx(), true, ['runs only when you press Run Once'], []],
  ];
  test.each(table)('%s', (_n, held, next, c, destructive, has, hasNot) => {
    const e = replicationEffect(held, next, c);
    expect(e.destructive).toBe(destructive);
    for (const h of has) expect(text(e.lines)).toContain(h);
    for (const h of hasNot) expect(text(e.lines)).not.toContain(h);
    if (!destructive && has.length === 0) expect(e.lines).toEqual([]);
  });
});

describe('rulesView: lifecycle effects', () => {
  const table: Array<[string, LifecycleRuleConfig | null, LifecycleRuleConfig, RuleContext, boolean, string[], string[]]> = [
    // worker.rs:1883-1990: delete_batch, no delayed delete.
    ['a new delete rule: what, unknown count, no restore', null, lc(), ctx({ tick: '1h' }), true, ['It deletes the objects in bucket logs created more than 30d ago', 'Preview counts them on the saved rule', 'cannot be restored'], []],
    // lifecycle/mod.rs:24-31: a rule with no row is first due one tick after apply.
    ['a new rule first runs one tick after the save', null, lc(), ctx({ tick: '1h' }), true, ['Its first run is about 1h after you save it'], []],
    // lifecycle.rs:166-172: a disabled rule never runs, not even by Run Now.
    ['a rule saved off asks nothing', null, lc({ enabled: false }), ctx(), false, [], []],
    // scheduler.rs:80-90: a config change does not stop a run in flight.
    ['a change during a run: the run goes on as it was', lc(), lc({ expire_after: '7d' }), ctx({ row: { next_due_at: NOW / 1000 - 5, status: 'running' } }), true, ['The run in progress goes on with the rule as it was', 'due now'], []],
    // worker.rs:1753-1896: the copy replaces a destination key unless the same content; no separate verify.
    ['a transition: overwrite named, no verify claim', null, lc({ action: { type: 'transition', destination: { bucket: 'arch', prefix: 'a/' }, delete_source_after_success: true } }), ctx(), true, ['replaces an object there with the same key', 'deletes each original after its copy succeeded'], ['verif']],
    ['a copy-only transition: copies, no restore line', null, lc({ action: { type: 'transition', destination: { bucket: 'arch' } } }), ctx(), true, ['How many objects it copies is not known'], ['cannot be restored']],
    ['a copy to an unencrypted bucket', null, lc({ action: { type: 'transition', destination: { bucket: 'arch' } } }), ctx({ encrypts: (b) => b === 'logs' }), true, ['stored unencrypted'], []],
    ['retain-newest: keeps N, deletes the rest', null, lc({ action: { type: 'retain-newest', count: 3, protect_younger_than: '1d' }, expire_after: undefined }), ctx(), true, ['keeps the newest 3 objects', 'not one created less than 1d ago'], []],
    ['batch size only: nothing to say', lc(), lc({ batch_size: 5 }), ctx({ row: { next_due_at: null, status: 'completed' } }), false, [], []],
    ['lifecycle off', null, lc(), ctx({ on: false }), true, ['Lifecycle is off'], []],
  ];
  test.each(table)('%s', (_n, held, next, c, destructive, has, hasNot) => {
    const e = lifecycleEffect(held, next, c);
    expect(e.destructive).toBe(destructive);
    for (const h of has) expect(text(e.lines)).toContain(h);
    for (const h of hasNot) expect(text(e.lines)).not.toContain(h);
  });
});

describe('rulesView: forms', () => {
  test('a new replication rule has the server defaults (config_sections.rs:529-562)', () => {
    const r = replicationRuleOf({ ...replicationFormOf(null, [{ name: 'rule-1' }]), srcBucket: 'a', dstBucket: 'b' });
    expect(r).toMatchObject({ name: 'rule-2', enabled: true, interval: '24h', batch_size: 100, conflict: 'newer-wins', replicate_deletes: false });
  });
  test('a form round-trips a stored rule; prefixes end in /', () => {
    const stored = repl({ source: { bucket: 'src', prefix: 'a/' }, include_globs: ['*.log'] });
    expect(replicationRuleOf(replicationFormOf(stored, []))).toEqual(stored);
    expect(replicationRuleOf({ ...replicationFormOf(stored, []), srcPrefix: 'b' }).source.prefix).toBe('b/');
    const l = lc({ action: { type: 'retain-newest', count: 2 }, expire_after: undefined });
    expect(lifecycleRuleOf(lifecycleFormOf(l, []))).toEqual(l);
  });
  test('errors: a taken name, a typo in the batch, a missing bucket', () => {
    const f = replicationFormOf(null, []);
    const e = replicationErrors({ ...f, name: 'taken', batch: '1o', srcBucket: '' }, ['taken']);
    expect(Object.keys(e).sort()).toEqual(['batch_size', 'destination', 'name', 'source']);
    expect(lifecycleErrors({ ...lifecycleFormOf(null, []), bucket: 'b' }, [])).toEqual({});
  });
});

describe('rulesView: list edits', () => {
  const a = repl({ name: 'a' });
  const b = repl({ name: 'b' });
  test('an edit applies only to the rule the dialog held', () => {
    expect(withRule([a, b], a, { ...a, interval: '1h' })).toEqual([{ ...a, interval: '1h' }, b]);
    expect(withRule([{ ...a, interval: '2h' }, b], a, { ...a, interval: '1h' })).toBeNull();
    expect(withRule([b], a, a)).toBeNull();
    expect(withRule([a, b], a, { ...a, name: 'b' })).toBeNull();
    expect(withRule([a], null, b)).toEqual([a, b]);
    expect(withRule([a, b], null, b)).toBeNull();
  });
  test('a save keeps the stored fields the form does not show, and drops what the form removed', () => {
    const held = { ...lc({ expire_after: '30d' }), strict: true } as LifecycleRuleConfig;
    const retain = lc({ action: { type: 'retain-newest', count: 2 }, expire_after: undefined });
    delete retain.expire_after;
    expect(carryUnknown('lifecycle', held, retain)).toEqual({ ...retain, strict: true });
    expect(carryUnknown('replication', { ...repl(), strict_content_diff: true } as ReplicationRuleConfig, repl({ interval: '1h' }))).toEqual({ ...repl({ interval: '1h' }), strict_content_diff: true });
  });
  test('a duplicate takes the first free copy name', () => {
    expect(duplicateOf(a, [a, { name: 'a-copy' }]).name).toBe('a-copy-2');
  });
});

describe('rulesView: rows', () => {
  test.each([
    // replication/scheduler.rs:235-242
    ['replication', '1s', '5s'],
    ['replication', 'x', '30s'],
    ['replication', '10s', '10s'],
    // lifecycle/scheduler.rs:312-319
    ['lifecycle', '10s', '1m'],
    ['lifecycle', '', '1h'],
  ] as const)('%s tick %s runs as %s', (kind, raw, eff) => {
    expect(effectiveTick(kind, raw)).toBe(eff);
  });

  test.each([
    [undefined, true, 'Not saved yet'],
    // control.rs:30-45: a pause stops the run at its next check.
    [{ status: 'running', paused: true, enabled: true, detail: {} }, true, 'Pausing'],
    [{ status: 'cancelling', enabled: true, detail: {} }, true, 'Stopping'],
    [{ status: 'completed', enabled: false, detail: {} }, true, 'Off'],
    [{ status: 'completed', enabled: true, paused: true, detail: {} }, true, 'Paused'],
    [{ status: 'completed', enabled: true, detail: {} }, false, 'Not running: the switch is off'],
    [{ status: 'completed', enabled: true, detail: { deferred: 'bucket x has a job.' } }, true, 'Held: bucket x has a job'],
    [{ status: 'idle', enabled: true, detail: {} }, true, 'On'],
  ] as const)('state %#', (row, on, t) => {
    expect(ruleState(row as never, on).text).toBe(t);
  });

  test('last and next run lines', () => {
    expect(lastRunText({ status: 'idle' }, NOW)).toBe('Never ran');
    expect(lastRunText({ status: 'running' }, NOW)).toBeNull();
    expect(lastRunText({ status: 'paused', last_run_at: NOW / 1000 - 120 }, NOW)).toBe('Last run 2m ago: Stopped by Pause');
    expect(nextRunLine({ trigger: 'scheduled', enabled: true, status: 'completed', next_due_at: NOW / 1000 + 600 }, true, NOW)).toBe('Next run in ~10 min');
    // With the switch off no rule runs on schedule.
    expect(nextRunLine({ trigger: 'scheduled', enabled: true, status: 'completed', next_due_at: NOW / 1000 + 600 }, false, NOW)).toBeNull();
  });
});

describe('rulesView: actions on a saved rule', () => {
  const row = { enabled: true, paused: false, status: 'completed' as const };
  test.each([
    // replication.rs:57-61 (section off), :62-66 (off or paused runs once).
    ['replication', false, row, 'Replication is off'],
    ['replication', true, { ...row, enabled: false }, null],
    ['replication', true, { ...row, paused: true }, null],
    // lifecycle.rs:159-197.
    ['lifecycle', false, row, 'Lifecycle is off'],
    ['lifecycle', true, { ...row, enabled: false }, 'The rule is off'],
    ['lifecycle', true, { ...row, paused: true }, 'The rule is paused'],
    ['lifecycle', true, { ...row, status: 'running' as const }, 'A run is in progress'],
  ] as const)('%s run block %#', (kind, on, r, block) => {
    expect(runBlock(kind, on, r)).toBe(block);
  });

  test('a replication rule that is off runs once', () => {
    expect(runLabel('replication', { enabled: false })).toBe('Run Once');
    expect(runLabel('lifecycle', { enabled: false })).toBe('Run Now');
  });

  test('Run Now of a copy-only replication rule asks nothing; with deletes it asks with an unknown count', () => {
    expect(replicationRunAsk(repl(), row, () => null)).toBeNull();
    const ask = replicationRunAsk(repl({ replicate_deletes: true }), { ...row, paused: true }, () => null);
    expect(ask?.destructive).toBe(true);
    expect(text(ask?.lines ?? [])).toContain('not known');
    expect(text(ask?.lines ?? [])).toContain('It runs once. The rule stays paused');
  });

  test('the preview counts are the run counts (totals; the list is capped)', () => {
    const e = previewEffect({ objects_scanned: 500, objects_affected: 120, objects_deleted: 120, bytes_affected: 2048, candidates: Array.from({ length: 100 }, () => ({ bucket: 'b', key: 'k', action: 'delete', delete_source_after_success: false, created_at: '', size: 1 })) });
    expect(e).toMatchObject({ destructive: true, shown: 100, total: 120 });
    expect(e.lines[0]).toBe('The run deletes 120 objects, 2.0 KiB in all, of 500 objects in scope');
    const none = previewEffect({ objects_scanned: 3, objects_affected: 0, bytes_affected: 0, candidates: [] });
    expect(none.destructive).toBe(false);
    expect(none.lines[0]).toContain('No object is due');
    const copy = previewEffect({ objects_scanned: 3, objects_affected: 2, objects_copied: 2, bytes_affected: 0, candidates: [] });
    expect(copy.destructive).toBe(false);
  });

  test('stop, pause and delete words follow the server', () => {
    // jobs.rs:1074-1094 keeps the replication cursor; lifecycle.rs:130-154 drops it.
    expect(stopText('replication')).toContain('goes on from where it stopped');
    expect(stopText('lifecycle')).toContain('starts again from the first object');
    // A pause stops the run in flight (control.rs:30-45): the classic "this run goes on" was false.
    expect(pauseText('replication', true)).toContain('The run in progress stops');
    expect(pauseText('lifecycle', false)).toContain('Run Now is refused');
    expect(deleteRuleText('replication')).toContain('The copies on the destination stay');
  });
});

describe('rulesView: switching a kind on', () => {
  test('lists only the rules that delete or replace, with when they act', () => {
    const rows = new Map([['d', { next_due_at: null, status: 'idle' }]]);
    const lines = switchOnEffect('replication', [repl({ name: 'c' }), repl({ name: 'd', replicate_deletes: true }), repl({ name: 'off', enabled: false, replicate_deletes: true })], rows, { tick: '30s', now: NOW, encrypts: () => null });
    expect(lines).toHaveLength(1);
    expect(lines[0]).toMatch(/^d: .*due now/);
    expect(switchOnEffect('lifecycle', [lc()], new Map(), { tick: '1h', now: NOW, encrypts: () => null })[0]).toContain('Its first run is about 1h after this');
  });
});
