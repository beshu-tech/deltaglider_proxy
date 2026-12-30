import { readFileSync } from 'node:fs';
import { describe, expect, test } from 'vitest';
import type { RunEntry } from '../adminApi';
import {
  bucketChoices,
  canRemove,
  failureObject,
  failuresCaption,
  jobsParams,
  kindChoices,
  oldRuleLink,
  parseJobsQuery,
  removeAsk,
  RETENTION_NOTE,
  runActions,
  runCountsText,
  runListCount,
  runObjectsText,
  retryWaitText,
  runNote,
  runProgressText,
  runStatusWord,
  runTimeText,
  showsFailures,
  splitRunId,
  startedByText,
  stopAsk,
  stoppedRunNote,
  STATUS_CHOICES,
  stopVerb,
  waitText,
} from '../next/jobRunsView';
import { failureLine } from '../failureReason';
import { citeProblems, fact } from '../test/serverFacts';

/** The server facts every text of the Jobs page comes from. Each one names the Rust code that holds it (file under src/ + token); each test names the facts it holds to. */
const FACTS = {
  cancelQueued: fact('a cancel of a queued one-off settles it `cancelled` at once (200 cancelled); a running one, or a queued migrate that ran, turns `cancelling` (200 cancelling); else 409', ['config_db/job_store/oneoffs.rs', 'return Ok(CancelOutcome::CancelledImmediately);'], ['config_db/job_store/oneoffs.rs', `let ran_migrate = "kind = 'migrate' AND started_at IS NOT NULL";`], ['config_db/job_store/status.rs', '(S::Running, E::Cancel) => Some(S::Cancelling),'], ['api/admin/maintenance.rs', 'AdminError::conflict("job is not active (already finished)")']),
  repeatCancel: fact('Cancel moves only queued and running; a cancel of a `cancelling` job is a 409', ['config_db/job_store/status.rs', '(S::Queued, E::Cancel) => Some(S::Cancelled),'], ['api/admin/maintenance.rs', 'AdminError::conflict("job is not active (already finished)")']),
  remove: fact('Remove deletes the row of an ended one-off and its failures; 409 while active, 404 unknown; it changes no object', ['config_db/job_store/oneoffs.rs', '"DELETE FROM job_runs WHERE id = ? AND {ONEOFF} AND status NOT IN {}",'], ['api/admin/maintenance.rs', '"the job is still active: cancel it first",'], ['api/admin/maintenance.rs', 'return Err(AdminError::gone(crate::admin_entity::AdminEntity::Job));']),
  killRepl: fact('Stop Run names the run id; 409 "The run already ended" when that run does not run; a killed replication run is `cancelled` and its cursor is kept', ['api/admin/jobs.rs', 'The run already ended{on}, so nothing was stopped.'], ['replication/worker.rs', '!i.killed && !i.stopped_paused && !i.stopped_deferred && !i.hit_fatal_error && !i.truncated;'], ['replication/worker.rs', 'RunStatus::Cancelled\n    } else if i.stopped_paused {']),
  retryWait: fact('a transient stop sends a one-off back to the queue with its first start kept, a note that ends "(retry n of m)" and a next time', ['maintenance/worker.rs', 'the job runs again where it stopped (retry {n} of'], ['config_db/job_store/oneoffs.rs', 'pub fn oneoff_defer(']),
  killLc: fact('a lifecycle kill stops at the next object (250 ms stop poll) and drops the cursor', ['lifecycle/worker.rs', 'const STOP_POLL: std::time::Duration = std::time::Duration::from_millis(250);'], ['lifecycle/worker.rs', 'let _ = db.lock().await.jobs().rule_set_cursor(']),
  verifyCounts: fact('a finished verify stores total = the source objects compared, processed = the matches, skipped = the objects it could not read', ['replication/verify.rs', 'total: Some(o.source_objects as i64),'], ['replication/verify.rs', 'processed: o.matched as i64,'], ['replication/verify.rs', 'skipped: o.unresolved as i64,']),
  deletePage: fact('a delete job checks its stop between pages of 1000 keys', ['maintenance/delete.rs', 'const PAGE_KEYS: usize = 1000;'], ['jobs/walk.rs', 'Some(c) => c.check().await,']),
  copyPage: fact('a move works in pages of 500 and deletes the sources of a page only when every copy of it landed', ['maintenance/bulk_copy.rs', 'pub const PAGE_ITEMS: usize = 500;'], ['maintenance/bulk_copy.rs', 'pub(crate) fn sources_to_delete(outcomes: &[ItemOutcome]) -> Option<Vec<usize>> {'], ['maintenance/bulk_copy.rs', 'ItemOutcome::Failed(_) | ItemOutcome::Unanswered(_) | ItemOutcome::Held']),
  phaseCheck: fact('re-encrypt, backfill and migrate phases check the stop every 20 objects', ['maintenance/paged.rs', 'pub(crate) const CANCEL_CHECK_EVERY: usize = 20;'], ['maintenance/paged.rs', 'check_every: Some(CANCEL_CHECK_EVERY),']),
  migrate: fact('pre-flip cancel deletes this job\'s copies and keeps the source; the flip is not undone; a cancel in cleanup (delete_source) stops deleting and settles `completed` with a note', ['maintenance/migrate.rs', 'let unwinds = unwind_allowed(&phase, routed);'], ['maintenance/migrate.rs', 'format!("source cleanup stopped by cancel{failures} — remaining source objects can be removed manually")'], ['maintenance/migrate.rs', 'Some((RunStatus::Completed, note))']),
  delayed: fact('a delayed delete is queued with not_before (at most 60 s); a cancel before then ends it before any key goes', ['maintenance/delete.rs', 'pub const MAX_DELAY_SECS: u64 = 60;'], ['config_db/job_store/mod.rs', 'pub fn not_before(&self) -> Option<i64> {']),
  deleteCounts: fact('processed = deleted, skipped = kept because changed (with a failure entry), failed = failed', ['maintenance/delete.rs', 'self.c.done += answer.deleted as i64;'], ['maintenance/delete.rs', 'self.c.skipped += answer.changed.len() as i64;'], ['maintenance/delete.rs', 'record_failure(self.db, self.job.id, key, CHANGED_ERROR).await? {']),
  copyCounts: fact('Copied/AlreadyMoved → processed; Exists → skipped; InPlace → in_place; Failed → failed; move deleted = sources deleted', ['maintenance/bulk_copy.rs', 'ItemOutcome::Copied(_) => self.c.processed += 1,'], ['maintenance/bulk_copy.rs', 'ItemOutcome::InPlace => self.c.in_place += 1,'], ['maintenance/bulk_copy.rs', 'ItemOutcome::Exists => self.c.skipped += 1,']),
  ruleStops: fact('a paused or deferred replication run keeps its cursor; a lifecycle run with retain-newest keeps none', ['replication/worker.rs', '!i.killed && !i.stopped_paused && !i.stopped_deferred && !i.hit_fatal_error && !i.truncated;'], ['lifecycle/worker.rs', 'async fn run_or_preview_retain_newest(']),
  failedFilter: fact('`failed` = status failed, or completed with failed > 0', ['config_db/job_store/runs.rs', "(status = 'failed' OR (status = 'completed'"]),
  note: fact('last_error = the row note (an error, a deferral reason, a cleanup note)', ['api/admin/jobs.rs', 'last_error: j.note.clone(),']),
  retention: fact('one-offs are kept 90 days; a rule keeps at most 1000 runs, and runs that changed nothing go after 30 days; runs of a deleted rule are not listed', ['config_db/job_store/oneoffs.rs', 'pub const ONEOFF_RETENTION_SECS: i64 = 90 * 86_400;'], ['config_db/job_store/rules.rs', 'pub(crate) const RUN_NOOP_RETENTION_SECS: i64 = 30 * 86_400;'], ['config_db/job_store/rules.rs', 'pub(crate) const RUN_HISTORY_MAX_PER_RULE: i64 = 1_000;'], ['api/admin/job_runs.rs', 'let repl_rules = cfg.replication.rules.clone();']),
  instance: fact('the jobs DB is node-local: the list and a cancel of a one-off are of this instance only', ['config_db/jobs_db.rs', 'super::config_db_path().with_file_name("deltaglider_jobs.db")']),
  replSkips: fact('skipped counts every planner skip (destination same or newer, identical, skip-if-dest-exists, excluded, internal, folder marker) and the objects skipped after repeated failures', ['replication/planner.rs', 'pub enum SkipReason {'], ['replication/worker/driver.rs', 'self.poison_skipped += 1;'], ['replication/worker/driver.rs', 'totals.objects_skipped = stats.objects_skipped as i64 + poison_skipped;']),
  lcSkips: fact('not_due and excluded are parts of skipped; a move whose destination check failed keeps its source, and a source that changed is kept', ['lifecycle/worker.rs', 'self.out.objects_not_due += 1;'], ['lifecycle/worker.rs', 'self.out.objects_excluded += 1;'], ['lifecycle/worker.rs', 'delete.dest_check = Some(DestCheck {']),
  origin: fact('`quota`, `boot` and `config` are runs that the proxy started, with no started_by; `api` and `file-browser` name the route of a delete, copy or move', ['api/admin/job_runs.rs', 'super::bucket_scan::QUOTA_ORIGIN => ("quota", None),'], ['api/admin/job_runs.rs', 'crate::maintenance::conversion::BOOT_ORIGIN => ("boot", None),'], ['api/admin/job_runs.rs', 'crate::maintenance::conversion::CONFIG_ORIGIN => ("config", None),'], ['config_db/job_store/mod.rs', 'Self::FileBrowser => "file-browser",']),
  kinds: fact('verify and scan are one-off kinds the kind filter accepts', ['jobs/mod.rs', 'Self::Verify,\n        Self::Scan,']),
  removeRoute: fact('`delete` on a rule id deletes the RULE; on `maintenance:<n>` it removes the job record', ['api/admin/jobs.rs', '(S::Replication | S::Lifecycle, A::Delete) => Route::RuleDelete,'], ['api/admin/jobs.rs', '(S::Maintenance, A::Delete) => Route::OneoffDelete,']),
  waitingFor: fact('a queued job of a kind that holds its bucket waits for the running job of those kinds, else for the oldest one queued before it', ['api/admin/jobs.rs', 'waiting_for: blocker.map(|b| JobWaitsFor {'], ['config_db/job_store/oneoffs.rs', 'pub fn oneoff_blocker(&self, job: &JobRun)']),
  failureRows: fact('only a delete job records its skipped (kept) objects as failures; replication, lifecycle, copy and backfill skips have no failure row', ['maintenance/delete.rs', 'record_failure(self.db, self.job.id, key, CHANGED_ERROR).await? {'], ['maintenance/bulk_copy.rs', 'ItemOutcome::Exists => self.c.skipped += 1,']),
} as const;

const NOW = 1_700_000_000_000;
const time = (ms: number) => new Date(ms).toISOString();
const run = (over: Partial<RunEntry> = {}): RunEntry => ({
  id: 'maintenance:7',
  job_id: 'maintenance:7',
  kind: 'delete',
  name: 'releases',
  scope: { bucket: 'releases' },
  trigger: 'oneoff',
  status: 'running',
  progress: { processed: 0, bytes: 0, failed: 0, skipped: 0 },
  origin: 'api/admin/job_runs.rs run_origin: `quota`, `boot` and `config` are runs that the proxy started, with no started_by; `api` and `file-browser` name the route of a delete, copy or move',
  started_by: 'dana',
  detail: { prefixes: ['old/'], objects: 0 },
  ...over,
});

describe('status words (status.rs RunStatus)', () => {
  test.each([
    ['queued', 'Waiting to start', 'neutral'],
    ['running', 'Running', 'neutral'],
    ['cancelling', 'Stopping', 'neutral'],
    ['cancelled', 'Stopped', 'warn'],
    ['paused', 'Stopped by a pause', 'warn'],
    ['deferred', 'Deferred by the proxy', 'warn'],
    ['completed', 'Completed', 'ok'],
    ['failed', 'Failed', 'bad'],
  ] as const)('%s', (status, text, tone) => {
    expect(runStatusWord(run({ status }))).toEqual({ text, tone });
  });

  test(`a completed run with failed objects says so (${FACTS.failedFilter.says})`, () => {
    expect(runStatusWord(run({ status: 'completed', progress: { processed: 9, bytes: 0, failed: 2, skipped: 0 } }))).toEqual({
      text: 'Completed, 2 failed',
      tone: 'warn',
    });
  });

  test('a running migrate names its phase', () => {
    expect(runStatusWord(run({ kind: 'migrate', phase: 'verify' })).text).toBe('Running: verifying the copies');
  });
});

describe('counts use the words of the kind', () => {
  test(`delete: skipped are the objects kept because they changed (${FACTS.deleteCounts.says})`, () => {
    const t = runCountsText(run({ progress: { processed: 10, bytes: 0, failed: 1, skipped: 2 } }));
    expect(t).toBe('10 deleted, 2 kept because they changed after the request, 1 failed');
  });

  test(`move: copied, deleted from the source, skipped, in place (${FACTS.copyCounts.says})`, () => {
    const t = runCountsText(
      run({ kind: 'move', progress: { processed: 5, deleted: 4, bytes: 0, failed: 1, skipped: 1 }, detail: { in_place: 3 } }),
    );
    expect(t).toBe('5 copied to the destination, 4 deleted from the source, 1 not moved: the destination held an object, 3 already in place, 1 failed');
  });

  test(`verify: what it compared, what matches, what differs and what it could not read (${FACTS.verifyCounts.says})`, () => {
    const progress = { processed: 7, total: 10, bytes: 0, failed: 0, skipped: 1 };
    expect(runCountsText(run({ kind: 'verify', status: 'completed', progress }))).toBe('10 compared, 7 match, 2 differ, 1 could not be read');
    // A run that found every object different is no empty run.
    expect(runCountsText(run({ kind: 'verify', status: 'completed', progress: { processed: 0, total: 4, bytes: 0, failed: 0, skipped: 0 } }))).toBe('4 compared, 4 differ');
  });

  test('verify: before it completes the counters are the scan, so no run says compared, match or differ', () => {
    const progress = { processed: 7, total: 10, bytes: 0, failed: 0, skipped: 1 };
    for (const status of ['running', 'failed', 'cancelled', 'paused'] as const) {
      const text = runCountsText(run({ kind: 'verify', status, progress }));
      expect(text).toBe('7 read, 1 could not be read');
      expect(text).not.toMatch(/compared|match|differ/);
    }
    expect(runObjectsText(run({ kind: 'verify', status: 'running', progress, total: 10 }))).toBe('8 of 10 objects so far: 7 read, 1 could not be read');
  });

  test('a run that counted nothing says so', () => {
    expect(runCountsText(run())).toBe('No object counted');
  });

  test('a running job with nothing done says only how far it is', () => {
    const progress = { processed: 0, total: 40, bytes: 0, failed: 0, skipped: 0 };
    expect(runObjectsText(run({ kind: 'copy', status: 'running', progress, total: 40 }))).toBe('0 of 40 objects so far');
  });

  test('lifecycle splits skipped when the run stored the split', () => {
    const t = runCountsText(run({ kind: 'lifecycle', progress: { processed: 3, deleted: 3, bytes: 0, failed: 0, skipped: 9, not_due: 7, excluded: 2 } }));
    expect(t).toBe('3 acted on, 3 deleted, 7 not old enough yet, 2 kept out by a filter');
  });

  test(`replication: skipped is not "in sync": some skipped objects are not on the destination (${FACTS.replSkips.says})`, () => {
    expect(runCountsText(run({ kind: 'replication', progress: { processed: 2, bytes: 0, failed: 0, skipped: 5 } }))).toBe('2 copied, 5 skipped');
  });

  test(`lifecycle: skips that are neither not due nor excluded still show (${FACTS.lcSkips.says})`, () => {
    const t = runCountsText(run({ kind: 'lifecycle', progress: { processed: 1, bytes: 0, failed: 0, skipped: 6, not_due: 2, excluded: 1 } }));
    expect(t).toBe('1 acted on, 2 not old enough yet, 1 kept out by a filter, 3 skipped for another reason');
    expect(runCountsText(run({ kind: 'lifecycle', progress: { processed: 0, bytes: 0, failed: 0, skipped: 4 } }))).toBe('4 skipped');
  });
});

describe('a job that has not started', () => {
  const queued = (over: Partial<RunEntry> = {}) => run({ status: 'queued', started_at: null, ...over });

  test(`it counts no object; a queued job names the job it waits behind (${FACTS.waitingFor.says})`, () => {
    expect(runProgressText(queued())).toBeNull();
    expect(runObjectsText(queued())).toBe('Not started');
    expect(runListCount(queued())).toBe('Not started');
    expect(runListCount(queued({ waiting_for: { id: 'maintenance:3', kind: 'reencrypt' } }))).toBe('Waiting for job #3 (re-encrypt) to finish.');
    expect(runListCount(run({ status: 'running', progress: { processed: 3, total: 10, bytes: 0, failed: 0, skipped: 0 } }))).toBe('3 of 10 objects so far');
  });
});

describe('a run that waits to try again', () => {
  const NOTE =
    "copy of 'data/e00.bin' failed — source remains authoritative: Storage error: Backend throttled: put_object throttled (status=503): service error — the job runs again where it stopped (retry 1 of 5)";
  const again = (over: Partial<RunEntry> = {}) =>
    run({ status: 'queued', kind: 'migrate', started_at: NOW / 1000 - 52, not_before: NOW / 1000 + 30, last_error: NOTE, ...over });

  test(`it is not new: the status says it waits to try again (${FACTS.retryWait.says})`, () => {
    expect(runStatusWord(again()).text).toBe('Waiting to try again');
    expect(runStatusWord(run({ status: 'queued', started_at: null })).text).toBe('Waiting to start');
  });

  test('the list line names the cause, the retry count and the next try, never "Not started"', () => {
    const text = runListCount(again(), { nowMs: NOW, time });
    expect(text).toBe(`The backend is busy. Retry 1 of 5, next try at ${time(NOW + 30_000)}`);
    expect(runListCount(again({ not_before: null }), { nowMs: NOW, time })).toBe('The backend is busy. Retry 1 of 5');
    expect(runObjectsText(again())).not.toBe('Not started');
  });

  test('its time is not "running for": it is queued', () => {
    const text = runTimeText(again(), NOW);
    expect(text).toMatch(/^First started /);
    expect(text).not.toMatch(/running for/);
  });
});

describe('progress and time', () => {
  test('an active run counts done of total, ended runs show none', () => {
    expect(runProgressText(run({ progress: { processed: 3, total: 10, bytes: 0, failed: 1, skipped: 1 } }))).toBe('5 of 10 objects so far');
    expect(runProgressText(run({ progress: { processed: 3, bytes: 0, failed: 0, skipped: 0 } }))).toBe('3 objects so far');
    // R23-14: the bytes the server counts show with the objects, before the total is known and after.
    expect(runProgressText(run({ progress: { processed: 0, bytes: 3_200_000_000, failed: 0, skipped: 0 } }))).toBe('0 objects so far, 3.0 GiB');
    expect(runProgressText(run({ progress: { processed: 3, total: 10, bytes: 1536, failed: 0, skipped: 0 } }))).toBe('3 of 10 objects so far, 1.5 KiB');
    expect(runProgressText(run({ status: 'completed' }))).toBeNull();
  });

  test('a run not started yet says when it was created', () => {
    expect(runTimeText(run({ status: 'queued', created_at: NOW / 1000 - 30 }), NOW)).toMatch(/^Created /);
    expect(runTimeText(run({ status: 'completed', started_at: NOW / 1000 - 120, finished_at: NOW / 1000 - 60 }), NOW)).toMatch(/took 1m$/);
    expect(runTimeText(run({ status: 'running', started_at: NOW / 1000 - 90 }), NOW)).toMatch(/running for 1m$/);
  });

  test(`a delayed delete says when it starts, only while that time is ahead (${FACTS.delayed.says})`, () => {
    expect(waitText(NOW / 1000 + 40, NOW, time)).toBe(`Does not start before ${time(NOW + 40_000)}`);
    expect(waitText(NOW / 1000 - 1, NOW, time)).toBeNull();
    expect(waitText(undefined, NOW, time)).toBeNull();
  });
});

describe('who started a run', () => {
  test(`a job the proxy queued names the proxy, not an admin (${FACTS.origin.says})`, () => {
    expect(startedByText({ origin: 'quota' })).toBe('The proxy, for a quota check');
    expect(startedByText({ origin: 'boot' })).toBe('The proxy, at start-up');
    expect(startedByText({ origin: 'config' })).toBe('The proxy, after a configuration change');
    expect(startedByText({ origin: 'api', started_by: 'ci-uploader' })).toBe('API · ci-uploader');
    expect(startedByText({ origin: 'unknown', started_by: 'dana' })).toBe('dana');
    expect(startedByText({ origin: 'admin', started_by: 'admin' })).toBe('Admin');
    expect(startedByText({ origin: 'file-browser', started_by: 'dana' })).toBe('File browser · dana');
  });

  test(`the kind filter offers every kind the list shows (${FACTS.kinds.says})`, () => {
    expect(kindChoices().map((c) => c.value)).toEqual(expect.arrayContaining(['verify', 'scan']));
  });
});

describe('notes', () => {
  test(`the row note is an error only on a failed job (${FACTS.note.says})`, () => {
    expect(runNote(run({ status: 'failed', last_error: 'listing failed.' }))).toEqual({ text: 'Listing failed', tone: 'bad' });
    expect(runNote(run({ status: 'queued', started_at: null, last_error: 'a write bucket is under maintenance' }))).toEqual({
      text: 'Note from the proxy: A write bucket is under maintenance',
      tone: 'neutral',
    });
    expect(runNote(run({ status: 'completed', last_error: 'source cleanup stopped by cancel' }))?.tone).toBe('warn');
    expect(runNote(run())).toBeNull();
  });

  test('a rule run in progress shows its latest failed object, so a throttled destination is visible', () => {
    const rule = { kind: 'replication', rule: 'r37-thr', trigger: 'continuous', last_error: 'destination store failed: the backend was busy' };
    expect(runNote(run({ ...rule, status: 'running' }))).toEqual({ text: 'Latest failure: Destination store failed: the backend was busy.', tone: 'warn' });
    expect(runNote(run({ ...rule, status: 'running', last_error: null }))).toBeNull();
    // A one-off that works again keeps its status words only.
    expect(runNote(run({ status: 'running', last_error: 'The backend is busy. Retry 1 of 5' }))).toBeNull();
  });

  test('R33-6: a note of several sentences keeps its final full stop, one sentence loses it', () => {
    const two = 'The migration stopped. Start it again with the option on, or empty the destination bucket first.';
    expect(runNote(run({ status: 'failed', last_error: two }))?.text).toBe(two);
    expect(runNote(run({ status: 'failed', last_error: 'Listing failed.' }))?.text).toBe('Listing failed');
  });

  test('R33-4: a run that works again shows no note of its last stop', () => {
    const last = "Copy of 'd/e005.bin' failed — the backend was busy — the job runs again where it stopped (retry 5 of 5)";
    expect(runNote(run({ status: 'running', last_error: last }))).toBeNull();
  });

  test('R34-9: a run that waits to try again says its cause once, in the Status row, and has no Note row', () => {
    const last = "Copy of 'd/e005.bin' failed — the backend was busy — the job runs again where it stopped (retry 1 of 5)";
    const waiting = run({ status: 'queued', started_at: NOW / 1000 - 5, last_error: last });
    expect(runNote(waiting)).toBeNull();
    expect(retryWaitText(waiting)).toBe("Copy of 'd/e005.bin' failed — the backend was busy. Retry 1 of 5");
    expect(retryWaitText(waiting)).not.toMatch(/cursor|where it stopped/);
  });

  test('R33-8: the list row says how many failed once', () => {
    const done = run({ status: 'completed', kind: 'copy', progress: { processed: 9, bytes: 0, failed: 1, skipped: 0 } });
    const word = runStatusWord(done).text;
    const text = `${word} · ${runListCount(done)}`;
    expect(text).toBe('Completed, 1 failed · 9 copied');
    expect(text.match(/1 failed/g)).toHaveLength(1);
    // The detail still counts them on its Objects line.
    expect(runObjectsText(done)).toBe('9 copied, 1 failed');
  });

  test('R33-2: the note of a waiting delete job and its failure row name the cause, for every job kind', () => {
    const chain = 'Storage error: Backend throttled: delete_object throttled (status=503): service error';
    const waiting = run({ status: 'queued', started_at: NOW / 1000 - 5, last_error: `delete of 'data/e040.bin' was not answered: ${chain} — the job runs again where it stopped (retry 2 of 5)` });
    expect(runListCount(waiting)).toBe('The backend is busy. Retry 2 of 5');
    for (const raw of [
      `${chain} (the backend did not answer in 5 tries)`,
      `copy a/k -> b/k: ${chain} (the backend did not answer in 5 tries)`,
      `rewrite_failed: could not read object metadata: ${chain} (the backend did not answer in 5 tries)`,
    ]) {
      expect(failureLine(raw)).toMatch(/he backend was busy and did not answer in 5 tries\.$/);
      expect(failureLine(raw)).not.toMatch(/SlowDown|Storage error|throttled/);
    }
  });

  test(`a paused or deferred rule run: only replication promises the next run goes on (${FACTS.ruleStops.says})`, () => {
    expect(stoppedRunNote({ kind: 'replication', status: 'paused' })).toBe('A pause stopped this run before its end. The next run continues from where this one stopped');
    expect(stoppedRunNote({ kind: 'lifecycle', status: 'deferred' })).not.toMatch(/continues/);
    expect(stoppedRunNote({ kind: 'lifecycle', status: 'completed' })).toBeNull();
    expect(stoppedRunNote({ kind: 'delete', status: 'paused' })).toBeNull();
  });
});

describe('actions', () => {
  test.each([
    ['replication', 'running', ['stop']],
    ['replication', 'completed', []],
    ['lifecycle', 'paused', []],
    ['delete', 'queued', ['stop']],
    ['delete', 'running', ['stop']],
    ['delete', 'cancelling', []],
    ['delete', 'completed', ['remove']],
    ['migrate', 'failed', ['remove']],
  ] as const)(`%s %s → %j (${FACTS.remove.says})`, (kind, status, actions) => {
    expect(runActions({ kind, status })).toEqual(actions);
  });

  test('the Stop verb names what stops', () => {
    expect(stopVerb({ kind: 'replication' })).toBe('Stop Run');
    expect(stopVerb({ kind: 'migrate' })).toBe('Stop Migration');
    expect(stopVerb({ kind: 'delete' })).toBe('Stop Job');
  });
});

describe('Stop confirmation: true in every branch', () => {
  const ask = (r: RunEntry, notBefore?: number) => stopAsk(r, { notBefore, nowMs: NOW, time });

  test(`a running delete stops after its page; what it deleted stays deleted (${FACTS.deletePage.says})`, () => {
    const a = ask(run({ progress: { processed: 1200, bytes: 0, failed: 0, skipped: 0 } }));
    expect(a.title).toBe('Stop the Delete Job on releases?');
    expect(a.text).toBe(
      'The job stops after its current page of up to 1,000 objects. Objects it deleted stay deleted. As last read, it deleted 1,200 objects',
    );
  });

  test(`a waiting delayed delete names its time and changes no further object (${FACTS.delayed.says}; ${FACTS.cancelQueued.says})`, () => {
    const a = ask(run({ status: 'queued' }), NOW / 1000 + 30);
    expect(a.text).toBe(
      `The job waits: it does not start before ${time(NOW + 30_000)}. A stop that arrives while it waits ends it, and the job changes no further object. If the job starts first, it stops after its current page of up to 1,000 objects`,
    );
  });

  test('a waiting job with no start time waits to start', () => {
    expect(ask(run({ status: 'queued' })).text).toMatch(/^The job waits to start\. A stop/);
  });

  test(`a move keeps the sources of a page with a failed copy (${FACTS.copyPage.says})`, () => {
    const a = ask(run({ kind: 'move', progress: { processed: 4, deleted: 4, bytes: 0, failed: 0, skipped: 0 } }));
    expect(a.text).toMatch(/A page with a failed copy keeps all its sources: those objects are in both places/);
    expect(a.text).toMatch(/As last read, it copied 4 objects to the destination and deleted 4 objects from the source$/);
  });

  test(`re-encrypt and backfill stop at the next check (${FACTS.phaseCheck.says})`, () => {
    expect(ask(run({ kind: 'reencrypt', detail: {} })).text).toBe(
      'The job stops at its next check. Objects it already processed stay as they are now, and the others stay as they were',
    );
  });

  test(`migrate before the flip: the last read can be old, so the text is a condition (${FACTS.migrate.says})`, () => {
    const a = ask(run({ kind: 'migrate', phase: 'copy', scope: { bucket: 'releases', target: 'aws-dr' }, detail: { delete_source: true } }));
    expect(a.title).toBe('Stop the Migration of releases?');
    expect(a.text).toBe(
      'If the stop arrives before the switch-over, the proxy deletes the copies this job made on backend aws-dr, and bucket releases stays on its current backend. A new migration then copies again from the start. Once the switch-over starts, a stop does not undo it',
    );
  });

  test(`migrate after the flip: not undone; a stop in cleanup ends as completed (${FACTS.migrate.says})`, () => {
    const withDelete = ask(run({ kind: 'migrate', phase: 'cleanup', scope: { bucket: 'releases', target: 'aws-dr' }, detail: { delete_source: true } }));
    expect(withDelete.text).toBe(
      'The switch-over to backend aws-dr is done or under way, and a stop does not undo it. A stop ends the deletion of the old copies. Those not yet deleted stay on the old backend, and the job ends as completed with a note',
    );
    const noDelete = ask(run({ kind: 'migrate', phase: 'flip', scope: { bucket: 'releases', target: 'aws-dr' }, detail: { delete_source: false } }));
    expect(noDelete.text).toBe('The switch-over to backend aws-dr is done or under way, and a stop does not undo it');
  });

  test(`a rule run uses the reviewed rule texts (${FACTS.killRepl.says}; ${FACTS.killLc.says})`, () => {
    const r = ask(run({ kind: 'replication', id: 'replication:nightly#4', job_id: 'replication:nightly', run_id: 4 }));
    expect(r.title).toBe('Stop the Run of nightly?');
    expect(r.text).toMatch(/A copy in transfer is cancelled, not finished\..*the next run goes on from where it stopped/);
    const l = ask(run({ kind: 'lifecycle', id: 'lifecycle:logs#2', job_id: 'lifecycle:logs', run_id: 2 }));
    expect(l.text).toMatch(/The run stops at the next object\. What it did stays, and the next run starts again from the first object/);
  });

  test(`Remove changes no object (${FACTS.remove.says})`, () => {
    expect(removeAsk(run({ status: 'completed' }))).toEqual({
      title: 'Remove This Delete Job From the List?',
      text: 'The proxy deletes the record of this job and of its failures. It changes no object',
    });
  });
});

describe('records and links', () => {
  test('a run id splits into its job and run number', () => {
    expect(splitRunId('replication:nightly#12')).toEqual({ jobId: 'replication:nightly', runId: 12 });
    expect(splitRunId('maintenance:7')).toEqual({ jobId: 'maintenance:7', runId: null });
    expect(splitRunId('replication:a#b')).toEqual({ jobId: 'replication:a#b', runId: null });
  });

  test('an old rule link names the rule to open; a run link and a one-off do not', () => {
    expect(oldRuleLink('replication:nightly')).toEqual({ kind: 'replication', rule: 'nightly' });
    expect(oldRuleLink('lifecycle:logs')).toEqual({ kind: 'lifecycle', rule: 'logs' });
    expect(oldRuleLink('replication:nightly#3')).toBeNull();
    expect(oldRuleLink('maintenance:7')).toBeNull();
  });

  test(`Remove goes only to a one-off id: on a rule id the same verb deletes the rule (${FACTS.removeRoute.says})`, () => {
    expect(canRemove('maintenance:7')).toBe(true);
    expect(canRemove('replication:nightly')).toBe(false);
    expect(canRemove('lifecycle:logs')).toBe(false);
  });

  test(`the Failures group shows only where the proxy records failure rows (${FACTS.failureRows.says})`, () => {
    const p = (failed: number, skipped: number) => ({ processed: 0, bytes: 0, failed, skipped });
    expect(showsFailures({ kind: 'replication', progress: p(0, 4) })).toBe(false);
    expect(showsFailures({ kind: 'replication', progress: p(1, 0) })).toBe(true);
    expect(showsFailures({ kind: 'delete', progress: p(0, 2) })).toBe(true);
    expect(showsFailures({ kind: 'copy', progress: p(0, 2) })).toBe(false);
    // A re-encrypt keeps up to 100 rows of objects it adopted, outside `failed` (oneoffs.rs:671-684, maintenance/worker.rs:1860-1864).
    expect(showsFailures({ kind: 'reencrypt', progress: p(0, 0) })).toBe(true);
  });

  test('query round trip drops unknown values and keeps the open run', () => {
    const q = parseJobsQuery('?status=failed&kind=delete&bucket=releases&job=maintenance%3A7&status2=x');
    expect(q).toEqual({ filters: { status: 'failed', kind: 'delete', bucket: 'releases' }, job: 'maintenance:7' });
    expect(jobsParams(q)).toEqual({ status: 'failed', kind: 'delete', rule: null, bucket: 'releases', noop: null, job: 'maintenance:7' });
    expect(parseJobsQuery('?status=bogus').filters).toEqual({});
  });

  test('the bucket filter keeps a bucket from the URL that is gone', () => {
    expect(bucketChoices(['a'], 'gone').map((c) => c.value)).toEqual(['all', 'a', 'gone']);
  });

  test(`a delete job's failures also list kept objects (${FACTS.deleteCounts.says})`, () => {
    expect(failuresCaption({ kind: 'delete' })).toMatch(/kept because it changed/);
    expect(failuresCaption({ kind: 'copy' })).toBeUndefined();
    expect(failureObject({ bucket: 'releases', object_key: 'a.zip', dest_key: 'b/a.zip' })).toBe('releases/a.zip → b/a.zip');
    expect(failureObject({ bucket: 'releases', object_key: 'a.zip', dest_bucket: 'downloads', dest_key: 'a.zip' })).toBe('releases/a.zip → downloads/a.zip');
    expect(failureObject({ object_key: '' })).toBe('the whole job');
    expect(failureObject({ bucket: 'ghost', object_key: '' })).toBe('ghost (the whole job)');
  });

  test(`retention words come from the server constants (${FACTS.retention.says})`, () => {
    const rs = (file: string) => readFileSync(new URL(`../../../../../src/${file}`, import.meta.url), 'utf8');
    const days = (src: string, name: string) => Number(new RegExp(`${name}: i64 = (\\d+) \\* 86_400`).exec(src)?.[1]);
    const rules = rs('config_db/job_store/rules.rs');
    const oneOffDays = days(rs('config_db/job_store/oneoffs.rs'), 'ONEOFF_RETENTION_SECS');
    const noopDays = days(rules, 'RUN_NOOP_RETENTION_SECS');
    const perRule = Number(/RUN_HISTORY_MAX_PER_RULE: i64 = ([\d_]+);/.exec(rules)?.[1].replace(/_/g, ''));
    expect([oneOffDays, noopDays, perRule].every(Number.isFinite)).toBe(true);
    expect(RETENTION_NOTE).toBe(
      `The proxy keeps an ended one-off job for ${oneOffDays} days. It keeps up to ${perRule.toLocaleString('en-US')} runs per rule, and a rule run that changed and failed nothing for ${noopDays} days. The runs of a deleted rule are not listed`,
    );
  });
});

test('every cite of a server fact names code that holds its token', () => {
  expect(citeProblems(FACTS)).toEqual([]);
});

test('no status choice is longer than a kind choice, so the three filter rows stay one line on a phone (UX r7 #14)', () => {
  const longest = Math.max(...kindChoices().map((k) => k.label.length));
  for (const c of STATUS_CHOICES) expect(c.label.length, c.label).toBeLessThanOrEqual(longest);
});
