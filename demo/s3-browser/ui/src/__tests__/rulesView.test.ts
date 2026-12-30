import { describe, expect, test } from 'vitest';
import type { LifecycleRuleConfig, ReplicationRuleConfig } from '../adminApi';
import { citeProblems, fact } from '../test/serverFacts';
import {
  carryUnknown,
  deleteRuleText,
  endedWord,
  duplicateOf,
  effectiveTick,
  failureText,
  lastRunText,
  lifecycleEffect,
  lifecycleErrors,
  lifecycleFormOf,
  lifecycleRuleOf,
  liveCopiesText,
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
  ruleInQuery,
  missingRuleText,
  ruleState,
  runBlock,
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

/** The server facts every text of these pages comes from. Each one names the Rust code that holds it (file under src/ + token); each test row names the facts it holds to. */
const FACTS = {
  conflict: fact('newer-wins replaces a destination object when the source created_at is later (a tie keeps it); content-diff replaces when the bytes differ, also a newer one; skip-if-dest-exists never replaces', ['replication/planner.rs', 'if src_meta.created_at > dest.created_at {'], ['replication/planner.rs', '(Some(dest), ConflictPolicy::ContentDiff) => {'], ['replication/planner.rs', '(Some(_), ConflictPolicy::SkipIfDestExists) => Decision::Skip {']),
  mirror: fact('Delete on Destination removes each key in the rule scope and filters that the source does not hold, whoever wrote it; the rule\'s own source seen through the destination is never a candidate', ['replication/walk.rs', 'if !self.cfg.selector.selects_key(&abs_src) {'], ['replication/walk.rs', 'if self.is_source_object(&abs_dest) {']),
  emptyHold: fact('a pass that lists no source object while the destination holds some deletes nothing, in the walk of every run (scheduled, Run Now, resumed); event deletes are not held', ['replication/walk.rs', 'pub fn deletes_held(src_entries: u64, dest_entries: u64) -> bool {'], ['replication/walk.rs', 'let held = deletes_held(self.stats.src_entries, self.stats.dest_entries);']),
  events: fact('a source delete through this proxy deletes the copy at the next check: only for an enabled rule, with replication on, a key in the rule scope; a paused rule is skipped', ['replication/event_consumer.rs', 'KeyAction::Delete if w.rule.replicate_deletes && key_in_rule_scope(w.rule, w.key) => {'], ['replication/event_consumer.rs', '.filter(|rule| rule.enabled)'], ['replication/event_consumer.rs', 'if !replication.enabled {']),
  pauseEvents: fact('a paused rule drops its events; a run after a pause stop goes on from its cursor, then the rule is due at once for a full pass', ['replication/event_consumer.rs', 'Ok(Some(st)) if st.paused => RuleGate::SkipPaused,'], ['replication/worker.rs', 'if was_resumed && after_pause_stop && decision.clear_cursor {']),
  resume: fact('Resume of a paused rule makes it due now', ['config_db/job_store/rules.rs', 'next_due_at = CASE WHEN paused = 1 THEN MIN(next_due_at, ?1) ELSE next_due_at END,']),
  pause: fact('a pause is a flag in the node-local jobs DB and stops a run at its next check; not a Run Now that started while paused (the waiver ends once a resume clears it)', ['jobs/control.rs', '} else if paused && !pause_waived {'], ['replication/worker.rs', 'if triggered_by == "run-now" && paused_at_start {'], ['config_db/job_store/rules.rs', '"UPDATE job_rules SET paused = ? WHERE kind = ? AND name = ?",']),
  newRow: fact('a rule with no row is due at once; an edit keeps next_due', ['config_db/job_store/rules.rs', '"INSERT OR IGNORE INTO job_rules (kind, name, next_due_at) VALUES (?, ?, ?)",'], ['replication/scheduler.rs', 'Ok(Some(st)) if st.next_due_at > now => false,']),
  rename: fact('a name that changes alone (the name, interval and enabled flag are not part of what a rule is) keeps the rows of the rule (pause, schedule, cursor, history); with another change the rule is new; 409 while a run is active', ['jobs/live_rules.rs', 'o.remove("name");'], ['jobs/live_rules.rs', 'o.remove("interval");'], ['config_apply.rs', 'let moves = before.renames(&live);'], ['config_apply.rs', 'if let Some(run) = db.jobs().rule_active_run(kind, name)? {']),
  lcAge: fact('age is created_at (when the proxy stored the object), else the S3 last-modified time', ['lifecycle/planner.rs', 'if meta.created_at <= expire_before {'], ['storage/s3/metadata.rs', 'resolve_created_at(get_value(&[mk::CREATED_AT]), created_at_fallback)']),
  lcFirst: fact('a lifecycle rule with no row is first due one tick after the apply', ['lifecycle/mod.rs', 'pub fn first_due_at(now: i64, tick_secs: i64) -> i64 {'], ['config_apply.rs', '.rule_ensure(RuleKind::Lifecycle, &rule.name, first_due)']),
  lcRunNow: fact('Run Now is refused with lifecycle off or the rule off; paused, 409', ['api/admin/lifecycle.rs', 'fn run_now_refusal(global_enabled: bool, rule_enabled: bool, rule: &str)'], ['api/admin/lifecycle.rs', 'is paused — resume it first']),
  replRunNow: fact('Run Now is refused with replication off; it runs a rule that is off or paused once', ['api/admin/replication.rs', 'if !repl.enabled {'], ['replication/worker.rs', 'if triggered_by == "run-now" && paused_at_start {']),
  inFlight: fact('a run whose rule changed (not its name or interval), went off or went away stops at its next check as deferred, with its cursor kept', ['jobs/control.rs', '} else if rule_changed {'], ['replication/worker.rs', 'Some(Stop::RuleChanged) => ControlVerdict::Deferred,'], ['lifecycle/worker.rs', 'Stop::RuleChanged => out.status = RunStatus::Deferred.as_str().to_string(),']),
  lcDelete: fact('delete_batch at once, each delete conditional on the object as listed; no delayed delete', ['lifecycle/worker.rs', 'PlannedLifecycleAction::Delete => Ok(Planned::Delete(PlannedDelete::of('], ['lifecycle/worker.rs', 'DeleteItem::only_if(']),
  transition: fact('the copy replaces the key unless the destination already holds the same content; the original goes after the copy succeeded, only if it is unchanged, with no separate verify', ['lifecycle/worker.rs', 'if destination_holds_it(meta, &dest) {'], ['lifecycle/worker.rs', '.then(|| PlannedDelete::of(key, meta, "transition-source-delete", false)),']),
  plaintext: fact('a copy into a bucket that does not encrypt is stored unencrypted: the copy re-stores plaintext bytes, and only an encrypting destination wrapper seals them', ['transfer.rs', 'crate::storage::encrypting::strip_encryption_markers(&mut user_metadata);'], ['transfer.rs', '.store_known_prior(']),
  stop: fact('this instance only; a killed replication run keeps its cursor, a killed lifecycle run drops it', ['api/admin/jobs.rs', '(Some(_), None) => false,'], ['replication/worker.rs', '!i.killed && !i.stopped_paused && !i.stopped_deferred && !i.hit_fatal_error && !i.truncated;'], ['lifecycle/worker.rs', 'let _ = db.lock().await.jobs().rule_set_cursor(']),
  deleteRule: fact('Delete Rule is refused while a run or verify is live; history goes; no object changes', ['api/admin/jobs.rs', 'has a run or verify in progress — stop it before deleting'], ['api/admin/jobs.rs', 'cfg.replication.rules.retain(|r| r.name != name);']),
  noDryRun: fact('replication has no preview of its deletes (filter_preview classifies globs only)', ['api/admin/jobs.rs', '(S::Lifecycle, A::Preview) => Route::LifecyclePreview,']),
  lcPreview: fact('preview counts are totals over the saved rule; the key list stops at response_cap', ['lifecycle/worker.rs', 'if self.out.candidates.len() < self.response_cap {']),
  defaults: fact('a new replication rule is on, batch 100, 24h, newer-wins, no deletes; a new lifecycle rule is off', ['config_sections.rs', 'fn default_batch_size() -> u32 {\n    100'], ['config_sections.rs', 'fn default_reconcile_interval() -> String {\n    "24h".to_string()'], ['config_sections.rs', 'fn default_rule_enabled() -> bool {\n    true'], ['config_sections.rs', '#[default]\n    NewerWins,'], ['config_sections.rs', 'pub name: String,\n\n    #[serde(default)]\n    pub enabled: bool,']),
  deferred: fact('a run ends deferred, cursor kept, when it hit the page limit, a maintenance job or the health gate stops it, a full destination disk refuses a copy, or the encryption witness refused a write', ['replication/worker.rs', '} else if i.truncated {'], ['replication/worker.rs', 'let gated = stop.is_none() && (self.maintenance_busy() || self.health_gated().await);'], ['replication/worker/driver.rs', 'let disk_full = refusal.is_disk();']),
  noIam: fact('a run copies through the engine as a job write, with no IAM user; replication_target_only is a bucket policy flag: no text claims a permission check', ['replication/worker.rs', 'origin: crate::types::WriteOrigin::Job,'], ['bucket_policy.rs', 'pub replication_target_only: bool,']),
  killDrops: fact('a kill is seen within one second and ends the walk, which drops every transfer in flight (it never waits for them); the cursor is saved on 16 events, not at the stop', ['replication/worker/driver.rs', 'kill_tick.tick() => {'], ['replication/worker/driver.rs', 'machine.drain(walk::DrainReason::Killed);'], ['replication/worker/driver.rs', 'events_since_flush >= 16 ||'], ['replication/worker/driver.rs', 'inflight: Inflight,']),
  eventCounts: fact('the live counts are in memory of this instance and restart with it; a delete is no copy', ['replication/event_consumer.rs', 'static EVENT_ACTIVITY: std::sync::LazyLock<'], ['replication/event_consumer.rs', '(true, KeyAction::Delete) => {']),
  pausedSkip: fact('Completed clears the cursor; killed, paused, deferred, failed-fatal and page-limit runs keep it, so the next run goes on from it', ['replication/worker.rs', '!i.killed && !i.stopped_paused && !i.stopped_deferred && !i.hit_fatal_error && !i.truncated;']),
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
    [uses('rename', 'newRow'), 'a rename alone keeps the rule, its history and its schedule', repl({ replicate_deletes: true }), repl({ name: 'r2', replicate_deletes: true }), ctx({ row: { next_due_at: NOW / 1000 + 3600, status: 'completed' } }), false, ['The rule keeps its pause, its next run and its run history', 'Saving does not start a run'], ['cannot be restored', 'is removed']],
    [uses('rename'), 'a rename together with the on/off switch is still a rename for the proxy: the name, interval and enabled flag are not part of the rule', repl({ replicate_deletes: true }), repl({ name: 'r2', enabled: false, replicate_deletes: true }), ctx({ row: { next_due_at: NOW / 1000 + 3600, status: 'completed' } }), false, ['The rule keeps its pause, its next run and its run history'], ['is removed']],
    [uses('newRow'), 'batch size only: nothing to say', repl({ replicate_deletes: true }), repl({ batch_size: 50, replicate_deletes: true }), ctx(), false, [], []],
    [uses('conflict'), 'to content-diff: overwrite of newer objects', repl(), repl({ conflict: 'content-diff' }), ctx(), true, ['also when the destination object is newer'], []],
    [uses('conflict'), 'to skip-if-dest-exists: never replaces, no question', repl(), repl({ conflict: 'skip-if-dest-exists' }), ctx(), false, ['It never replaces'], []],
    [uses('plaintext'), 'encrypted to unencrypted', null, repl({ conflict: 'skip-if-dest-exists' }), ctx({ encrypts: (b) => b === 'src' }), true, ['stored unencrypted'], []],
    [uses('plaintext'), 'encryption not known: no claim', null, repl({ conflict: 'skip-if-dest-exists' }), ctx({ encrypts: () => null }), false, ['It never replaces'], ['unencrypted']],
    [uses('plaintext'), 'destination encryption not known: no claim', null, repl({ conflict: 'skip-if-dest-exists' }), ctx({ encrypts: (b) => (b === 'src' ? true : null) }), false, ['It never replaces'], ['unencrypted']],
    [uses('rename', 'newRow'), 'a rename that turns deletes on runs at the next check', repl(), repl({ name: 'r2', replicate_deletes: true }), ctx({ row: { next_due_at: NOW / 1000 + 3600, status: 'completed' } }), true, ['the run history of r1 is removed', 'It runs at the next check'], ['Saving does not start']],
    [uses('deleteRule', 'conflict'), 'a new destination: old copies stay, and replacing there asks', repl(), repl({ destination: { bucket: 'other', prefix: '' } }), ctx(), true, ['The copies in bucket dst stay there', 'when the source object was created later'], []],
    [uses('conflict', 'deleteRule'), 'bucket and prefix do not run together: a+bc/ is not ab+c/', repl({ destination: { bucket: 'a', prefix: 'bc/' } }), repl({ destination: { bucket: 'ab', prefix: 'c/' } }), ctx(), true, ['The copies in a/bc/ stay there', 'when the source object was created later'], []],
    [uses('conflict'), 'a new source with newer-wins can replace destination objects, and asks', repl(), repl({ source: { bucket: 'other', prefix: '' } }), ctx(), true, ['when the source object was created later'], []],
    [uses('conflict'), 'a new source with content-diff asks', repl({ conflict: 'content-diff' }), repl({ conflict: 'content-diff', source: { bucket: 'src', prefix: 'x/' } }), ctx(), true, ['whenever the content differs'], []],
    [uses('conflict'), 'a new source that never replaces asks nothing', repl({ conflict: 'skip-if-dest-exists' }), repl({ conflict: 'skip-if-dest-exists', source: { bucket: 'other', prefix: '' } }), ctx(), false, ['It never replaces'], []],
    [uses('replRunNow'), 'replication off: no run until on', null, repl({ replicate_deletes: true }), ctx({ on: false }), true, ['Replication is off'], ['within']],
    [uses('replRunNow'), 'a rule saved off runs only by Run Now', null, repl({ enabled: false, replicate_deletes: true }), ctx(), true, ['runs only when you press Run Now'], []],
    [uses('inFlight'), 'turning deletes off during a run stops the run', repl({ replicate_deletes: true }), repl(), ctx({ row: { next_due_at: null, status: 'running' } }), false, ['The run in progress stops at its next check'], []],
  ];
  test.each(table)('[%s] %s', (_f, _n, held, next, c, destructive, has, hasNot) => {
    const e = replicationEffect(held, next, c);
    expect(e.destructive).toBe(destructive);
    for (const h of has) expect(text(e.lines)).toContain(h);
    for (const h of hasNot) expect(text(e.lines)).not.toContain(h);
    if (!destructive && has.length === 0) expect(e.lines).toEqual([]);
  });
});

test('a rule on a bucket that does not exist says so, and a known one does not (R1-08)', () => {
  const none = { exists: (b: string) => b === 'src' };
  const e = replicationEffect(null, repl({ source: { bucket: 'no-such-bucket', prefix: '' }, destination: { bucket: 'also-none', prefix: '' }, conflict: 'skip-if-dest-exists' }), ctx(none));
  expect(text(e.lines)).toContain('The bucket no-such-bucket does not exist');
  expect(text(e.lines)).not.toContain('also-none'); // a destination that is missing is refused by the form instead
  expect(e.destructive).toBe(false);
  expect(text(replicationEffect(null, repl({ source: { bucket: 'gone', prefix: '' }, destination: { bucket: 'src', prefix: '' } }), ctx(none)).lines)).toContain('The bucket gone does not exist');
  expect(replicationEffect(null, repl({ source: { bucket: 'src', prefix: '' }, destination: { bucket: 'src', prefix: '' }, conflict: 'skip-if-dest-exists' }), ctx(none)).lines.join()).not.toContain('not exist');
  expect(replicationEffect(null, repl({ conflict: 'skip-if-dest-exists' }), ctx({ exists: () => null })).lines.join()).not.toContain('not exist');
});

describe('rulesView: lifecycle effects', () => {
  const table: Array<[string, string, LifecycleRuleConfig | null, LifecycleRuleConfig, RuleContext, boolean, string[], string[]]> = [
    [uses('lcDelete', 'lcPreview'), 'a new delete rule: what, unknown count, no restore', null, lc(), ctx({ tick: '1h' }), true, ['It deletes the objects in bucket logs created more than 30d ago', 'Preview counts them on the saved rule', 'cannot be restored'], []],
    [uses('lcFirst'), 'a new rule first runs one tick after the save', null, lc(), ctx({ tick: '1h' }), true, ['Its first run is about 1h after you save it'], []],
    [uses('lcRunNow'), 'a rule saved off asks nothing', null, lc({ enabled: false }), ctx(), false, [], []],
    [uses('inFlight'), 'a change during a run stops it', lc(), lc({ expire_after: '7d' }), ctx({ row: { next_due_at: NOW / 1000 - 5, status: 'running' } }), true, ['The run in progress stops at its next check'], []],
    [uses('transition'), 'a transition: overwrite named, no verify claim', null, lc({ action: { type: 'transition', destination: { bucket: 'arch', prefix: 'a/' }, delete_source_after_success: true } }), ctx(), true, ['replaces an object there with the same key', 'deletes each original after its copy succeeded'], ['verif']],
    [uses('transition'), 'a copy-only transition: copies, no restore line', null, lc({ action: { type: 'transition', destination: { bucket: 'arch' } } }), ctx(), true, ['How many objects it copies is not known'], ['cannot be restored']],
    [uses('plaintext'), 'a copy to an unencrypted bucket', null, lc({ action: { type: 'transition', destination: { bucket: 'arch' } } }), ctx({ encrypts: (b) => b === 'logs' }), true, ['stored unencrypted'], []],
    [uses('lcDelete'), 'retain-newest: keeps N, deletes the rest', null, lc({ action: { type: 'retain-newest', count: 3, protect_younger_than: '1d' }, expire_after: undefined }), ctx(), true, ['keeps the newest 3 objects', 'not one created less than 1d ago'], []],
    [uses('lcFirst'), 'batch size only: nothing to say', lc(), lc({ batch_size: 5 }), ctx({ row: { next_due_at: null, status: 'completed' } }), false, [], []],
    [uses('lcRunNow'), 'lifecycle off', null, lc(), ctx({ on: false }), true, ['Lifecycle is off'], []],
    [uses('rename', 'lcFirst'), 'a rename with another change: a new rule, first run one tick after the save', lc(), lc({ name: 'l2', batch_size: 5 }), ctx({ tick: '1h', row: { next_due_at: NOW / 1000 + 60, status: 'completed' } }), false, ['the run history of l1 is removed', 'Its first run is about 1h after you save it'], []],
  ];
  test.each(table)('[%s] %s', (_f, _n, held, next, c, destructive, has, hasNot) => {
    const e = lifecycleEffect(held, next, c);
    expect(e.destructive).toBe(destructive);
    for (const h of has) expect(text(e.lines)).toContain(h);
    for (const h of hasNot) expect(text(e.lines)).not.toContain(h);
  });
});

describe('rulesView: a rename', () => {
  const DROPS = 'Save the new name alone, then the other changes: a rename together with another change drops the pause';
  const RUNS = 'Stop the run first: the proxy refuses a rename while the rule runs';
  test.each([
    ['paused, the name alone', { status: 'completed', paused: true }, repl({ name: 'r2' }), null],
    ['paused, the name and the interval', { status: 'completed', paused: true }, repl({ name: 'r2', interval: '2h' }), null],
    ['paused, and another change', { status: 'completed', paused: true }, repl({ name: 'r2', batch_size: 5 }), DROPS],
    ['running', { status: 'running', paused: false }, repl({ name: 'r2' }), RUNS],
    ['idle, and another change', { status: 'completed', paused: false }, repl({ name: 'r2', batch_size: 5 }), null],
    ['no rename', { status: 'running', paused: true }, repl({ batch_size: 5 }), null],
  ] as const)(`[${uses('rename', 'pause')}] %s`, (_n, row, next, block) => {
    expect(renameBlock(repl(), next, { next_due_at: null, ...row })).toBe(block);
  });
});

describe('rulesView: a paused rule', () => {
  const ctx = { on: true, row: { status: 'completed', paused: true, next_due_at: 1 }, tick: '30s', now: NOW, encrypts: () => false } as unknown as RuleContext;
  const PAUSED = /the rule is paused, so no scheduled run starts until you resume it/i;
  test('no text promises a scheduled run', () => {
    const renamed = replicationEffect(repl({ enabled: false }), repl({ name: 'r2' }), ctx).lines;
    expect(renamed[renamed.length - 1]).toMatch(PAUSED);
    const never = { ...ctx, row: { ...ctx.row, next_due_at: null } } as RuleContext;
    for (const c of [ctx, never]) {
      const lines = [...lifecycleEffect(lc({ enabled: false }), lc({ name: 'l2', enabled: true }), c).lines, ...switchOnEffect('lifecycle', [lc({ enabled: true })], new Map([[lc().name, c.row]]), c)];
      expect(lines.filter((l) => PAUSED.test(l))).toHaveLength(2);
      expect(lines.join()).not.toMatch(/first run is about|due now|next run is in/);
    }
  });
});

describe('rulesView: the switch-on dialog', () => {
  test('each sentence of a rule starts with a capital letter', () => {
    const c = { on: true, tick: '1h', now: NOW, encrypts: () => false, row: { status: 'idle', paused: true, next_due_at: 1 } } as unknown as RuleContext;
    const lines = switchOnEffect('lifecycle', [lc({ enabled: true })], new Map([[lc().name, c.row]]), c);
    expect(lines).toHaveLength(1);
    for (const sentence of lines[0].split('. ').slice(1)) expect(sentence).toMatch(/^[A-Z]/);
  });
});

describe('rulesView: forms', () => {
  test(`[${uses('defaults')}] a new replication rule has the server defaults`, () => {
    const r = replicationRuleOf({ ...replicationFormOf(null), name: 'mirror', srcBucket: 'a', dstBucket: 'b' });
    expect(r).toMatchObject({ name: 'mirror', enabled: true, interval: '24h', batch_size: 100, conflict: 'newer-wins', replicate_deletes: false });
    // R17-K: the name starts empty (the dialog shows a placeholder), so typing never appends to a made-up name.
    expect(replicationFormOf(null).name).toBe('');
    expect(lifecycleFormOf(null).name).toBe('');
    // A new lifecycle rule is off, as on the server.
    expect(lifecycleRuleOf({ ...lifecycleFormOf(null), bucket: 'b' }).enabled).toBe(false);
  });
  test('a form round-trips a stored rule; prefixes end in /', () => {
    const stored = repl({ source: { bucket: 'src', prefix: 'a/' }, include_globs: ['*.log'] });
    expect(replicationRuleOf(replicationFormOf(stored))).toEqual(stored);
    expect(replicationRuleOf({ ...replicationFormOf(stored), srcPrefix: 'b' }).source.prefix).toBe('b/');
    const l = lc({ action: { type: 'retain-newest', count: 2 }, expire_after: undefined });
    expect(lifecycleRuleOf(lifecycleFormOf(l))).toEqual(l);
  });
  test('errors: a taken name, a typo in the batch, a missing bucket', () => {
    const f = replicationFormOf(null);
    const e = replicationErrors({ ...f, name: 'taken', batch: '1o', srcBucket: '' }, ['taken']);
    expect(Object.keys(e).sort()).toEqual(['batch_size', 'destination', 'name', 'source']);
    expect(lifecycleErrors({ ...lifecycleFormOf(null), name: 'l', bucket: 'releases' }, [])).toEqual({});
  });
  test('errors: a destination bucket that does not exist, or one that holds the source (UX r9 #8)', () => {
    const f = { ...replicationFormOf(null), name: 'r', srcBucket: 'src', dstBucket: 'does-not-exist' };
    const exists = (b: string) => b !== 'does-not-exist';
    expect(replicationErrors(f, [], exists).destination).toMatch(/does-not-exist does not exist/);
    expect(replicationErrors(f, [], () => null).destination).toBeUndefined();
    const same = { ...f, dstBucket: 'src' };
    expect(replicationErrors(same, [], exists).destination).toMatch(/holds the source/);
    expect(replicationErrors({ ...same, srcPrefix: 'a/', dstPrefix: '' }, [], exists).destination).toMatch(/holds the source/);
    expect(replicationErrors({ ...same, srcPrefix: 'a/', dstPrefix: 'b/' }, [], exists).destination).toBeUndefined();
    expect(replicationErrors({ ...same, srcPrefix: 'a/', dstPrefix: 'a/b/' }, [], exists).destination).toMatch(/inside the source/);
  });
  test('errors: a destination inside the source prefix, a missing source bucket (UX r10 #1, #2)', () => {
    const f = { ...replicationFormOf(null), name: 'r', srcBucket: 'releases', dstBucket: 'releases', srcPrefix: 'builds/', dstPrefix: 'builds/sub/' };
    const exists = (b: string) => b !== 'nope-src';
    expect(replicationErrors(f, [], exists).destination).toMatch(/inside the source/);
    expect(replicationErrors({ ...f, srcPrefix: '', dstPrefix: 'mirror/' }, [], exists).destination).toMatch(/inside the source/);
    // A glob can stop the copy of its own output: the proxy judges that rule.
    expect(replicationErrors({ ...f, exclude: 'sub/**' }, [], exists).destination).toBeUndefined();
    // Disjoint prefixes, and another bucket, are fine.
    expect(replicationErrors({ ...f, dstPrefix: 'other/' }, [], exists).destination).toBeUndefined();
    expect(replicationErrors({ ...f, dstBucket: 'mirror' }, [], exists).destination).toBeUndefined();
    const gone = { ...f, srcBucket: 'nope-src', dstBucket: 'mirror' };
    expect(replicationErrors(gone, [], exists).source).toMatch(/nope-src does not exist/);
    expect(replicationErrors(gone, [], () => null).source).toBeUndefined();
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
    expect(carryUnknown('replication', dup, replicationRuleOf(replicationFormOf(dup)))).toEqual(dup);
  });
});

describe('rulesView: rows', () => {
  test.each([
    // replication/scheduler.rs:235-242
    ['replication', '1s', '5s'],
    ['replication', 'x', '30s'],
    ['replication', '10s', '10s'],
    ['replication', '2d', '1d'],
    // lifecycle/scheduler.rs:312-319
    ['lifecycle', '10s', '1m'],
    ['lifecycle', '', '1h'],
    ['lifecycle', '30d', '7d'],
  ] as const)('%s tick %s runs as %s', (kind, raw, eff) => {
    expect(effectiveTick(kind, raw)).toBe(eff);
  });

  test.each([
    [undefined, true, 'Not saved yet'],
    // control.rs:30-45: a pause stops the run at its next check.
    [{ status: 'running', paused: true, enabled: true, detail: {} }, true, 'Pausing'],
    // A Run Now of a paused rule goes to its end (worker.rs:456-465).
    [{ status: 'running', paused: true, enabled: true, pause_waived: true, detail: {} }, true, 'Running once; the rule stays paused'],
    [{ status: 'cancelling', enabled: true, detail: {} }, true, 'Stopping'],
    [{ status: 'completed', enabled: false, detail: {} }, true, 'Off'],
    // R54-6: Pause on an Off rule: the chip says so, as the menu says Resume.
    [{ status: 'completed', enabled: false, paused: true, detail: {} }, true, 'Off and paused'],
    [{ status: 'completed', enabled: true, paused: true, detail: {} }, true, 'Paused'],
    [{ status: 'completed', enabled: true, detail: {} }, false, 'Not running: the switch is off'],
    [{ status: 'completed', enabled: true, detail: { deferred: 'bucket x has a job.' } }, true, 'Held: bucket x has a job'],
    [{ status: 'idle', enabled: true, detail: {} }, true, 'On'],
  ] as const)(`[${uses('pause')}] state %#`, (...args) => {
    const [row, on, t] = args as unknown as [never, boolean, string];
    expect(ruleState(row, on).text).toBe(t);
  });

  test('last and next run lines', () => {
    expect(lastRunText('replication', { status: 'idle' }, NOW)).toBe('Never ran');
    expect(lastRunText('replication', { status: 'running' }, NOW)).toBeNull();
    expect(failureText({ last_error: 'destination store failed: the backend was busy' })).toBe('Latest failure: Destination store failed: the backend was busy.');
    expect(failureText({ last_error: null })).toBeNull();
    expect(failureText(undefined)).toBeNull();
    expect(lastRunText('replication', { status: 'paused', last_run_at: NOW / 1000 - 120 }, NOW)).toBe('Last run 2m ago: Stopped by Pause');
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

  test(`[${uses('replRunNow', 'lcRunNow', 'lcPreview', 'noDryRun')}] Run Now of a replication rule always asks (the proxy has no dry run); with deletes it asks with an unknown count`, () => {
    const plain = replicationRunAsk(repl(), row, () => null);
    expect(plain?.destructive).toBe(false);
    expect(text(plain?.lines ?? [])).toContain('It copies the objects in');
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
    const why = previewEffect({ objects_scanned: 6, objects_affected: 0, objects_ignored: 2, objects_protected: 2, bytes_affected: 0, candidates: [] });
    expect(why.lines.join('. ')).toContain('2 are ignored by qualify (too small or too young), 2 are spared by protect_younger_than');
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

  test(`[${uses('stop', 'killDrops', 'pause', 'deleteRule')}] stop, pause and delete words follow the server`, () => {
    // jobs.rs:1074-1094 keeps the replication cursor; lifecycle.rs:130-154 drops it.
    expect(stopText('replication')).toContain('goes on from where it stopped');
    // driver.rs drops the transfers in flight at a kill: the old "stops after the objects in transfer" was false.
    expect(stopText('replication')).toContain('A copy in transfer is cancelled, not finished');
    expect(stopText('replication')).not.toContain('after the objects in transfer');
    expect(stopText('lifecycle')).toContain('starts again from the first object');
    // A pause stops the run in flight (control.rs:30-45): the classic "this run goes on" was false.
    expect(pauseText('replication', true)).toContain('The run in progress stops');
    expect(pauseText('lifecycle', false)).toContain('Run Now is refused');
    // The pause flag is in the node-local jobs DB.
    expect(pauseText('replication', false)).toContain('the other proxy instances pause it too');
    expect(deleteRuleText('replication')).toContain('The copies on the destination stay');
  });
});

describe('rulesView: live counts', () => {
  test(`[${uses('eventCounts')}] the counts name this instance, and a delete is no copy`, () => {
    const row = { kind: 'replication', detail: { events: { copied: 14, deleted: 1, failed: 2 } } } as Parameters<typeof liveCopiesText>[0];
    expect(liveCopiesText(row)).toBe('Live changes on this instance since it started: 14 copied · 1 deleted · 2 failed');
    expect(liveCopiesText({ kind: 'replication', detail: {} } as Parameters<typeof liveCopiesText>[0])).toBeNull();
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

test('every cite of a server fact names code that holds its token', () => {
  expect(citeProblems(FACTS)).toEqual([]);
});

describe('rulesView: the rule of a URL', () => {
  test('?rule= names it; an old ?job=<kind>:<rule> names it for its own kind only', () => {
    expect(ruleInQuery('?ui=next&rule=nightly', 'replication')).toBe('nightly');
    expect(ruleInQuery('?job=replication%3Anightly', 'replication')).toBe('nightly');
    expect(ruleInQuery('?job=replication%3Anightly', 'lifecycle')).toBeNull();
    expect(ruleInQuery('?job=replication%3Anightly%233', 'replication')).toBeNull();
    expect(ruleInQuery('?job=maintenance%3A7', 'replication')).toBeNull();
    expect(ruleInQuery('', 'lifecycle')).toBeNull();
  });
  test('a missing rule is said plainly', () => {
    expect(missingRuleText('lifecycle', 'gone')).toBe('No lifecycle rule is named “gone”. It was renamed or deleted, or the link is wrong');
  });
});
