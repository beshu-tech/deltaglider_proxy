import { describe, expect, test } from 'vitest';
import type { LifecycleRuleConfig, ReplicationRuleConfig } from '../adminApi';
import {
  carryUnknown,
  deleteRuleText,
  endedWord,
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
  renameBlock,
  resumeAsk,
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

/** The server facts every text of these pages comes from (checked in the source, file:line). Each test row names the facts it holds to. */
const FACTS = {
  conflict: 'replication/planner.rs:259-325: newer-wins replaces a destination object when the source created_at is later (a tie keeps it); content-diff replaces when the bytes differ, also a newer one; skip-if-dest-exists never replaces',
  mirror: 'replication/walk.rs:1335-1372: Delete on Destination removes each key in the rule scope and filters that the source does not hold, whoever wrote it',
  emptyHold: 'replication/walk.rs:420-428, called at 1620 in the walk of every run (scheduled, Run Now, resumed): a pass that lists no source object deletes nothing; event deletes are not held',
  events: 'replication/event_consumer.rs:1243-1252 (in rule scope), 239 (enabled rules only), 286-288 (replication on), 536-541 (paused rules skipped): a source delete through this proxy deletes the copy at the next check',
  pauseEvents: 'replication/event_consumer.rs:529-541: a paused rule drops its events; replication/worker.rs:418-430, 664-669: a run after a pause stop goes on from its cursor, then the rule is due at once for a full pass',
  resume: 'config_db/job_store/rules.rs:204-213: Resume of a paused rule makes it due now',
  pause: 'jobs/control.rs:3-11, 28-46: a pause is a flag in the node-local jobs DB and stops a run at its next check; replication/worker.rs:455-465: not a Run Now that started while paused (the waiver ends once the run sees the rule unpaused, control.rs:169-171); the jobs API does not show the waiver',
  newRow: 'config_db/job_store/rules.rs:109-120, replication/scheduler.rs:80-90: a rule with no row is due at once; an edit keeps next_due',
  rename: 'config_apply.rs:61-90, config_db/job_store/rules.rs:238-312 (rules_reconcile): an apply drops every local row of a name the config no longer has: history, cursor, lease and pause; the server does not refuse a rename',
  killByName: 'api/admin/jobs.rs:1074-1093: Stop Run of replication finds the run by rule name, on this node only, else 409',
  renameLease: 'coordination/lease.rs:141-175, config_db/job_store/mod.rs:379-401: the local lease is the rule row, so after a rename the next renewal fails and the run stops as lease lost; coordination/s3_lease.rs:247-290: the S3 lease is an object the apply does not touch, so the run goes on',
  lcAge: 'lifecycle/planner.rs:352: age is created_at (when the proxy stored the object), else the modification time',
  lcFirst: 'lifecycle/mod.rs:24-31, config_apply.rs:92-107: a lifecycle rule with no row is first due one tick after the apply',
  lcRunNow: 'api/admin/lifecycle.rs:159-197: Run Now is refused with lifecycle off or the rule off; 246-258: paused, 409',
  replRunNow: 'api/admin/replication.rs:53-66: Run Now is refused with replication off; it runs a rule that is off or paused once',
  inFlight: 'lifecycle/scheduler.rs:85-88, 142, 214 and replication/scheduler.rs:55, 73: the rule and the switch are read before a run starts; replication/worker.rs:415-470: a run reads its rule at its start; no worker reads the switch again, so an edit or the switch does not stop it',
  lcDelete: 'lifecycle/worker.rs:1883-1990: delete_batch at once; no delayed delete',
  transition: 'lifecycle/worker.rs:1753-1896: the copy replaces the key unless it holds the same content; the original goes after the copy call succeeded, with no separate verify',
  plaintext: 'transfer.rs:645-653 (engine.store): a copy into a bucket that does not encrypt is stored unencrypted',
  stop: 'api/admin/jobs.rs:1074-1093, api/admin/lifecycle.rs:125-154: this instance only; replication/worker.rs:924-946 (settle_run: a killed run keeps its cursor), lifecycle/worker.rs:1118-1128 (a cancelled run drops it)',
  deleteRule: 'api/admin/jobs.rs:1102-1260: Delete Rule is refused while a run or verify is live; history goes; no object changes',
  noDryRun: 'api/admin/jobs.rs routes: replication has no preview of its deletes (filter_preview classifies globs only)',
  lcPreview: 'lifecycle/worker.rs:952-966: preview counts are totals over the saved rule; the key list stops at response_cap',
  defaults: 'config_sections.rs:1432-1444 (replication rule on, batch 100, 24h), 885-888 (lifecycle rule off)',
  deferred: 'replication/worker.rs:924-946 (settle_run: the page limit), 1040 (a job or the health gate), worker/driver.rs:347-365, 510-527 (a full destination disk, or the encryption witness refused a write; transfer.rs:1168, 1214): the run ends deferred and keeps its cursor',
  noIam: 'replication/worker.rs:773-795: a run copies through the engine as a job write, with no IAM user; replication_target_only is a bucket policy flag (bucket_policy.rs:90): no text claims a permission check',
  pausedSkip: 'replication/worker.rs:924-946: Completed clears the cursor; killed, paused, deferred and fatal runs keep it, so the next run goes on from it',
} as const;
type Fact = keyof typeof FACTS;
/** Facts that no text states, with the reason. */
const UNSTATED: Partial<Record<Fact, string>> = { noIam: 'the pages make no claim about permissions', lcAge: 'the age caption of the form states it; no effect row', emptyHold: 'the Delete on Destination caption states it' };
const used = new Set<Fact>();
const uses = (...f: Fact[]) => {
  for (const x of f) used.add(x);
  return f.join(', ');
};

describe('rulesView: replication effects (server facts in each row)', () => {
  // [facts, name, held, next, ctx, destructive, must contain, must not contain]
  const table: Array<[string, string, ReplicationRuleConfig | null, ReplicationRuleConfig, RuleContext, boolean, string[], string[]]> = [
    [uses('conflict'), 'a new rule names when it replaces objects on the destination, and asks', null, repl(), ctx(), true, ['It replaces an object on the destination when the source object was created later'], []],
    [uses('conflict'), 'a new rule that never replaces asks nothing', null, repl({ conflict: 'skip-if-dest-exists' }), ctx(), false, ['It never replaces'], []],
    [uses('mirror', 'events', 'noDryRun'), 'a new rule with deletes: whose objects, event deletes, count unknown, no restore', null, repl({ replicate_deletes: true }), ctx(), true, ['that bucket src does not hold, also objects that other tools wrote there', 'A delete of a source object through this proxy deletes its copy at the next check', 'not known: the proxy has no dry run', 'cannot be restored'], []],
    [uses('newRow'), 'a new destructive rule runs at the next tick', null, repl({ replicate_deletes: true }), ctx({ tick: '45s' }), true, ['It runs at the next check, within 45s'], []],
    [uses('newRow'), 'turning deletes on: saving starts no run, the next due time shows', repl(), repl({ replicate_deletes: true }), ctx({ row: { next_due_at: NOW / 1000 + 3600, status: 'completed' } }), true, ['Saving does not start a run: its next run is in about 60 min'], []],
    [uses('rename', 'newRow'), 'a rename: a new rule for the proxy, history gone, and it runs at the next check', repl({ replicate_deletes: true }), repl({ name: 'r2', replicate_deletes: true }), ctx({ row: { next_due_at: NOW / 1000 + 3600, status: 'completed' } }), false, ['The proxy takes it as a new rule: the run history of r1 is removed', 'A pause or a run of r1 on another proxy instance cannot be seen from here', 'It runs at the next check'], ['cannot be restored', 'Saving does not start']],
    [uses('newRow'), 'batch size only: nothing to say', repl({ replicate_deletes: true }), repl({ batch_size: 50, replicate_deletes: true }), ctx(), false, [], []],
    [uses('conflict'), 'to content-diff: overwrite of newer objects', repl(), repl({ conflict: 'content-diff' }), ctx(), true, ['also when the destination object is newer'], []],
    [uses('conflict'), 'to skip-if-dest-exists: never replaces, no question', repl(), repl({ conflict: 'skip-if-dest-exists' }), ctx(), false, ['It never replaces'], []],
    [uses('plaintext'), 'encrypted to unencrypted', null, repl({ conflict: 'skip-if-dest-exists' }), ctx({ encrypts: (b) => b === 'src' }), true, ['stored unencrypted'], []],
    [uses('plaintext'), 'encryption not known: no claim', null, repl({ conflict: 'skip-if-dest-exists' }), ctx({ encrypts: () => null }), false, ['It never replaces'], ['unencrypted']],
    [uses('plaintext'), 'destination encryption not known: no claim', null, repl({ conflict: 'skip-if-dest-exists' }), ctx({ encrypts: (b) => (b === 'src' ? true : null) }), false, ['It never replaces'], ['unencrypted']],
    [uses('rename', 'newRow'), 'a rename that turns deletes on runs at the next check', repl(), repl({ name: 'r2', replicate_deletes: true }), ctx({ row: { next_due_at: NOW / 1000 + 3600, status: 'completed' } }), true, ['It runs at the next check'], ['Saving does not start']],
    [uses('deleteRule', 'conflict'), 'a new destination: old copies stay, and replacing there asks', repl(), repl({ destination: { bucket: 'other', prefix: '' } }), ctx(), true, ['The copies in bucket dst stay there', 'when the source object was created later'], []],
    [uses('conflict', 'deleteRule'), 'bucket and prefix do not run together: a+bc/ is not ab+c/', repl({ destination: { bucket: 'a', prefix: 'bc/' } }), repl({ destination: { bucket: 'ab', prefix: 'c/' } }), ctx(), true, ['The copies in a/bc/ stay there', 'when the source object was created later'], []],
    [uses('conflict'), 'a new source with newer-wins can replace destination objects, and asks', repl(), repl({ source: { bucket: 'other', prefix: '' } }), ctx(), true, ['when the source object was created later'], []],
    [uses('conflict'), 'a new source with content-diff asks', repl({ conflict: 'content-diff' }), repl({ conflict: 'content-diff', source: { bucket: 'src', prefix: 'x/' } }), ctx(), true, ['whenever the content differs'], []],
    [uses('conflict'), 'a new source that never replaces asks nothing', repl({ conflict: 'skip-if-dest-exists' }), repl({ conflict: 'skip-if-dest-exists', source: { bucket: 'other', prefix: '' } }), ctx(), false, ['It never replaces'], []],
    [uses('replRunNow'), 'replication off: no run until on', null, repl({ replicate_deletes: true }), ctx({ on: false }), true, ['Replication is off'], ['within']],
    [uses('replRunNow'), 'a rule saved off runs only by Run Once', null, repl({ enabled: false, replicate_deletes: true }), ctx(), true, ['runs only when you press Run Once'], []],
    [uses('inFlight'), 'turning deletes off during a run: the run goes on with its deletes', repl({ replicate_deletes: true }), repl(), ctx({ row: { next_due_at: null, status: 'running' } }), false, ['The run in progress goes on with the rule as it was, also its deletes: Stop Run ends it'], []],
  ];
  test.each(table)('[%s] %s', (_f, _n, held, next, c, destructive, has, hasNot) => {
    const e = replicationEffect(held, next, c);
    expect(e.destructive).toBe(destructive);
    for (const h of has) expect(text(e.lines)).toContain(h);
    for (const h of hasNot) expect(text(e.lines)).not.toContain(h);
    if (!destructive && has.length === 0) expect(e.lines).toEqual([]);
  });
});

describe('rulesView: lifecycle effects', () => {
  const table: Array<[string, string, LifecycleRuleConfig | null, LifecycleRuleConfig, RuleContext, boolean, string[], string[]]> = [
    [uses('lcDelete', 'lcPreview'), 'a new delete rule: what, unknown count, no restore', null, lc(), ctx({ tick: '1h' }), true, ['It deletes the objects in bucket logs created more than 30d ago', 'Preview counts them on the saved rule', 'cannot be restored'], []],
    [uses('lcFirst'), 'a new rule first runs one tick after the save', null, lc(), ctx({ tick: '1h' }), true, ['Its first run is about 1h after you save it'], []],
    [uses('lcRunNow'), 'a rule saved off asks nothing', null, lc({ enabled: false }), ctx(), false, [], []],
    [uses('inFlight'), 'a change during a run: the run goes on as it was', lc(), lc({ expire_after: '7d' }), ctx({ row: { next_due_at: NOW / 1000 - 5, status: 'running' } }), true, ['The run in progress goes on with the rule as it was', 'due now'], []],
    [uses('transition'), 'a transition: overwrite named, no verify claim', null, lc({ action: { type: 'transition', destination: { bucket: 'arch', prefix: 'a/' }, delete_source_after_success: true } }), ctx(), true, ['replaces an object there with the same key', 'deletes each original after its copy succeeded'], ['verif']],
    [uses('transition'), 'a copy-only transition: copies, no restore line', null, lc({ action: { type: 'transition', destination: { bucket: 'arch' } } }), ctx(), true, ['How many objects it copies is not known'], ['cannot be restored']],
    [uses('plaintext'), 'a copy to an unencrypted bucket', null, lc({ action: { type: 'transition', destination: { bucket: 'arch' } } }), ctx({ encrypts: (b) => b === 'logs' }), true, ['stored unencrypted'], []],
    [uses('lcDelete'), 'retain-newest: keeps N, deletes the rest', null, lc({ action: { type: 'retain-newest', count: 3, protect_younger_than: '1d' }, expire_after: undefined }), ctx(), true, ['keeps the newest 3 objects', 'not one created less than 1d ago'], []],
    [uses('lcFirst'), 'batch size only: nothing to say', lc(), lc({ batch_size: 5 }), ctx({ row: { next_due_at: null, status: 'completed' } }), false, [], []],
    [uses('lcRunNow'), 'lifecycle off', null, lc(), ctx({ on: false }), true, ['Lifecycle is off'], []],
    [uses('rename', 'lcFirst'), 'a rename: a new rule, first run one tick after the save', lc(), lc({ name: 'l2' }), ctx({ tick: '1h', row: { next_due_at: NOW / 1000 + 60, status: 'completed' } }), false, ['The proxy takes it as a new rule: the run history of l1 is removed', 'A pause or a run of l1 on another proxy instance cannot be seen from here', 'Its first run is about 1h after you save it'], []],
  ];
  test.each(table)('[%s] %s', (_f, _n, held, next, c, destructive, has, hasNot) => {
    const e = lifecycleEffect(held, next, c);
    expect(e.destructive).toBe(destructive);
    for (const h of has) expect(text(e.lines)).toContain(h);
    for (const h of hasNot) expect(text(e.lines)).not.toContain(h);
  });
});

describe('rulesView: a rename', () => {
  test.each([
    // The pause is a row of the old name, which the apply drops.
    [uses('rename', 'pause'), { status: 'completed', paused: true }, 'Resume the rule first: a rename drops its pause'],
    [uses('rename', 'killByName', 'renameLease'), { status: 'running', paused: false }, 'Stop the run first: after a rename, Stop Run and Pause cannot reach the run. It stops at its next lease renewal, or with a coordination bucket it can go on to its end'],
    [uses('rename'), { status: 'completed', paused: false }, null],
  ] as const)('[%s] %#', (_f, row, block) => {
    expect(renameBlock({ name: 'r1' }, 'r2', { next_due_at: null, ...row })).toBe(block);
    expect(renameBlock({ name: 'r1' }, 'r1', { next_due_at: null, ...row })).toBeNull();
  });
});

describe('rulesView: forms', () => {
  test(`[${uses('defaults')}] a new replication rule has the server defaults`, () => {
    const r = replicationRuleOf({ ...replicationFormOf(null, [{ name: 'rule-1' }]), srcBucket: 'a', dstBucket: 'b' });
    expect(r).toMatchObject({ name: 'rule-2', enabled: true, interval: '24h', batch_size: 100, conflict: 'newer-wins', replicate_deletes: false });
    // A new lifecycle rule is off, as on the server: it does nothing until turned on.
    expect(lifecycleRuleOf({ ...lifecycleFormOf(null, []), bucket: 'b' }).enabled).toBe(false);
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
  test('a duplicate takes the first free copy name and keeps every field, also one the form does not show', () => {
    const src = { ...a, strict_content_diff: true } as ReplicationRuleConfig;
    const dup = duplicateOf(src, [a, { name: 'a-copy' }]);
    expect(dup.name).toBe('a-copy-2');
    // The dialog of a duplicate carries the fields of its start.
    expect(carryUnknown('replication', dup, replicationRuleOf(replicationFormOf(dup, [])))).toEqual(dup);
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
    // A Run Now of a paused rule goes to its end (worker.rs:456-465).
    [{ status: 'running', paused: true, enabled: true, detail: {} }, true, 'Running once; the rule stays paused', true],
    [{ status: 'cancelling', enabled: true, detail: {} }, true, 'Stopping'],
    [{ status: 'completed', enabled: false, detail: {} }, true, 'Off'],
    [{ status: 'completed', enabled: true, paused: true, detail: {} }, true, 'Paused'],
    [{ status: 'completed', enabled: true, detail: {} }, false, 'Not running: the switch is off'],
    [{ status: 'completed', enabled: true, detail: { deferred: 'bucket x has a job.' } }, true, 'Held: bucket x has a job'],
    [{ status: 'idle', enabled: true, detail: {} }, true, 'On'],
  ] as const)(`[${uses('pause')}] state %#`, (...args) => {
    const [row, on, t, runOnce] = args as unknown as [never, boolean, string, boolean | undefined];
    expect(ruleState(row, on, Boolean(runOnce)).text).toBe(t);
  });

  test('last and next run lines', () => {
    expect(lastRunText('replication', { status: 'idle' }, NOW)).toBe('Never ran');
    expect(lastRunText('replication', { status: 'running' }, NOW)).toBeNull();
    expect(lastRunText('replication', { status: 'paused', last_run_at: NOW / 1000 - 120 }, NOW)).toBe('Last run 2m ago: Stopped by Pause');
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

  test(`[${uses('replRunNow', 'lcRunNow', 'lcPreview', 'noDryRun')}] Run Now of a copy-only replication rule asks nothing; with deletes it asks with an unknown count`, () => {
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

  test(`[${uses('deferred')}] a deferred pass names its causes per kind`, () => {
    expect(endedWord('deferred', 'replication')).toContain('the pass reached its page limit');
    expect(endedWord('deferred', 'replication')).toContain('the destination disk was full');
    expect(endedWord('deferred', 'replication')).toContain('the encryption check refused a write');
    expect(endedWord('deferred', 'lifecycle')).not.toContain('page limit');
  });

  test.each([
    // The last run ended clean: its cursor is gone, so the next run walks everything.
    ['completed', 'It runs at the next check, within 30s, a full pass', 'This includes the copies of objects deleted on the source during the pause'],
    ['idle', 'It runs at the next check, within 30s, a full pass', 'This includes the copies'],
    // A pause stopped the run: it goes on from the cursor, then the rule is due at once (worker.rs:664-669).
    ['paused', 'It runs at the next check, within 30s. It goes on from where the pause stopped it, then makes a full pass at once', 'This includes the copies'],
    // Any other end can keep the cursor, and the rule is not made due again.
    ['deferred', 'It runs at the next check, within 30s. It can go on from where the last run stopped', 'The next full pass deletes the copies of objects deleted on the source during the pause'],
  ] as const)(`[${uses('resume', 'pauseEvents', 'pausedSkip', 'mirror')}] Resume after a run that ended %s asks, and says where it goes on`, (last, starts, catches) => {
    const e = resumeAsk(repl({ replicate_deletes: true }), { on: true, tick: '30s', last });
    expect(e?.destructive).toBe(true);
    expect(text(e?.lines ?? [])).toContain(starts);
    expect(text(e?.lines ?? [])).toContain(catches);
    if (last !== 'completed' && last !== 'idle') expect(text(e?.lines ?? [])).not.toContain('a full pass. ');
  });
  test('Resume asks nothing for a rule with no deletes, or with replication off', () => {
    expect(resumeAsk(repl(), { on: true, tick: '30s', last: 'completed' })).toBeNull();
    expect(resumeAsk(repl({ replicate_deletes: true }), { on: false, tick: '30s', last: 'completed' })).toBeNull();
  });

  test(`[${uses('stop', 'pause', 'deleteRule')}] stop, pause and delete words follow the server`, () => {
    // jobs.rs:1074-1094 keeps the replication cursor; lifecycle.rs:130-154 drops it.
    expect(stopText('replication')).toContain('goes on from where it stopped');
    expect(stopText('lifecycle')).toContain('starts again from the first object');
    // A pause stops the run in flight (control.rs:30-45): the classic "this run goes on" was false.
    expect(pauseText('replication', true)).toContain('The run in progress stops');
    expect(pauseText('lifecycle', false)).toContain('Run Now is refused');
    // The pause flag is in the node-local jobs DB.
    expect(pauseText('replication', false)).toContain('on this proxy instance only');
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

test('every server fact drives a text test, or says why no text states it', () => {
  const missing = (Object.keys(FACTS) as Fact[]).filter((f) => !used.has(f) && !UNSTATED[f]);
  expect(missing).toEqual([]);
});
