import { readFileSync } from 'node:fs';
import { describe, expect, test } from 'vitest';
import type { JobRunEntry, RunEntry } from '../adminApi';
import {
  bucketChoices,
  canRemove,
  failureObject,
  failuresCaption,
  jobsParams,
  kindChoices,
  missingRuleRun,
  oldRuleFilter,
  oneOffRecord,
  parseJobsQuery,
  removeAsk,
  RETENTION_NOTE,
  RULE_RUNS_READ,
  ruleRunRecord,
  runActions,
  runCountsText,
  runNote,
  runProgressText,
  runStatusWord,
  runTimeText,
  showsFailures,
  splitRunId,
  startedByText,
  stopAsk,
  stoppedRunNote,
  stopVerb,
  waitText,
} from '../next/jobRunsView';

/** The server facts every text of the Jobs page comes from (checked in the source, file:line). Each test names the facts it holds to. */
const FACTS = {
  cancelQueued: 'api/admin/maintenance.rs:718-764 + config_db/job_store/oneoffs.rs:810-839: a cancel of a queued one-off settles it `cancelled` at once (200 cancelled); a running one, or a queued migrate that ran, turns `cancelling` (200 cancelling); else 409',
  repeatCancel: 'config_db/job_store/status.rs:136-137: Cancel moves only queued and running; a cancel of a `cancelling` job is a 409',
  remove: 'api/admin/maintenance.rs:692-713 + oneoffs.rs:511: Remove deletes the row of an ended one-off and its failures; 409 while active, 404 unknown; it changes no object',
  killRepl: 'api/admin/jobs.rs:1074-1094: Stop Run acts by rule name on the running run, this node only; 409 when none runs. replication/worker.rs:924-945: a killed run is `cancelled`, the cursor is kept',
  killLc: 'api/admin/lifecycle.rs:130-154; lifecycle/worker.rs:337 (250 ms stop poll), 1101: a kill stops at the next object and drops the cursor',
  deletePage: 'maintenance/delete.rs:46 (PAGE_KEYS 1000), 287: a delete job checks its stop between pages',
  copyPage: 'maintenance/bulk_copy.rs:46 (500 per page), 171-190 sources_to_delete: a move deletes the sources of a page only when every copy of it landed',
  phaseCheck: 'maintenance/paged.rs:22 CANCEL_CHECK_EVERY = 20: re-encrypt, backfill and migrate phases check the stop every 20 objects',
  migrate: 'maintenance/migrate.rs:30-42, 586-609: pre-flip cancel deletes this job\'s copies and keeps the source; the flip is not undone; a cancel in cleanup (delete_source) stops deleting and settles `completed` with a note',
  delayed: 'maintenance/delete.rs:18-24, 52; config_db/job_store/mod.rs:150-163: a delayed delete is queued with not_before (≤ 60 s); a cancel before then ends it before any key goes',
  deleteCounts: 'maintenance/delete.rs:463-490, worker.rs:1615-1633: processed = deleted, skipped = kept because changed (with a failure entry), failed = failed',
  copyCounts: 'maintenance/bulk_copy.rs:405-433: Copied/AlreadyMoved → processed; Exists → skipped; InPlace → in_place; Failed → failed; move deleted = sources deleted',
  ruleStops: 'replication/worker.rs:909-945: a paused or deferred replication run keeps its cursor; lifecycle/worker.rs:1245-1300: a lifecycle run with retain-newest keeps none',
  failedFilter: 'config_db/job_store/runs.rs runs_page: `failed` = status failed, or completed with failed > 0',
  note: 'api/admin/jobs.rs:327-432 maintenance_job_view: last_error = the row note (an error, a deferral reason, a cleanup note)',
  retention: 'oneoffs.rs:59 (90 days), worker.rs:272; rules.rs:97-104, 607-632 (≤1000 per rule, no-op runs > 30 days dropped); job_runs.rs:249-268 (runs of a deleted rule not listed)',
  instance: 'jobs DB node-local (config_db/jobs_db.rs); jobs.rs:1086-1090: kill and cancel reach this instance only',
  replSkips: 'replication/planner.rs:28-43, 238-266 (dest same or newer, identical, skip-if-dest-exists, excluded, internal, folder marker); replication/worker/driver.rs:312-328, 683 (objects skipped after repeated failures): all count as skipped',
  lcSkips: 'lifecycle/worker.rs:56-72 (not_due and excluded are parts of skipped), 987, 1789 (a move whose destination check failed keeps its source), 2007 (the source changed)',
  origin: 'api/admin/job_runs.rs:62-69 (every one-off but a browser job is `admin`), 261 (started_by = the stored origin); bucket_scan.rs:51, 308 (`quota`); maintenance/conversion.rs:703-709 (`boot`)',
  kinds: 'jobs/mod.rs:102-136 + job_runs.rs:156-164: verify and scan are one-off kinds the kind filter accepts',
  runsRead: 'api/admin/jobs.rs:845 (`/jobs/:id/runs` gives at most 100 runs); rules.rs:104 (the proxy keeps up to 1,000 per rule)',
  removeRoute: 'api/admin/jobs.rs:134-136: `delete` on a rule id deletes the RULE; on `maintenance:<n>` it removes the job record',
  failureRows: 'maintenance/delete.rs:479-490: only a delete job records its skipped (kept) objects as failures; replication, lifecycle, copy and backfill skips have no failure row',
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
  origin: 'file-browser',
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

  test(`a completed run with failed objects says so (${FACTS.failedFilter})`, () => {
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
  test(`delete: skipped are the objects kept because they changed (${FACTS.deleteCounts})`, () => {
    const t = runCountsText(run({ progress: { processed: 10, bytes: 0, failed: 1, skipped: 2 } }));
    expect(t).toBe('10 deleted, 2 kept because they changed after the request, 1 failed');
  });

  test(`move: copied, deleted from the source, skipped, in place (${FACTS.copyCounts})`, () => {
    const t = runCountsText(
      run({ kind: 'move', progress: { processed: 5, deleted: 4, bytes: 0, failed: 1, skipped: 1 }, detail: { in_place: 3 } }),
    );
    expect(t).toBe('5 copied to the destination, 4 deleted from the source, 1 not moved: the destination held an object, 3 already in place, 1 failed');
  });

  test('a run that counted nothing says so', () => {
    expect(runCountsText(run())).toBe('No object counted');
  });

  test('lifecycle splits skipped when the run stored the split', () => {
    const t = runCountsText(run({ kind: 'lifecycle', progress: { processed: 3, deleted: 3, bytes: 0, failed: 0, skipped: 9, not_due: 7, excluded: 2 } }));
    expect(t).toBe('3 acted on, 3 deleted, 7 not old enough yet, 2 kept out by a filter');
  });

  test(`replication: skipped is not "in sync": some skipped objects are not on the destination (${FACTS.replSkips})`, () => {
    expect(runCountsText(run({ kind: 'replication', progress: { processed: 2, bytes: 0, failed: 0, skipped: 5 } }))).toBe('2 copied, 5 skipped');
  });

  test(`lifecycle: skips that are neither not due nor excluded still show (${FACTS.lcSkips})`, () => {
    const t = runCountsText(run({ kind: 'lifecycle', progress: { processed: 1, bytes: 0, failed: 0, skipped: 6, not_due: 2, excluded: 1 } }));
    expect(t).toBe('1 acted on, 2 not old enough yet, 1 kept out by a filter, 3 skipped for another reason');
    expect(runCountsText(run({ kind: 'lifecycle', progress: { processed: 0, bytes: 0, failed: 0, skipped: 4 } }))).toBe('4 skipped');
  });
});

describe('progress and time', () => {
  test('an active run counts done of total, ended runs show none', () => {
    expect(runProgressText(run({ progress: { processed: 3, total: 10, bytes: 0, failed: 1, skipped: 1 } }))).toBe('5 of 10 objects so far');
    expect(runProgressText(run({ progress: { processed: 3, bytes: 0, failed: 0, skipped: 0 } }))).toBe('3 objects so far');
    expect(runProgressText(run({ status: 'completed' }))).toBeNull();
  });

  test('a run not started yet says when it was created', () => {
    expect(runTimeText(run({ status: 'queued', created_at: NOW / 1000 - 30 }), NOW)).toMatch(/^Created /);
    expect(runTimeText(run({ status: 'completed', started_at: NOW / 1000 - 120, finished_at: NOW / 1000 - 60 }), NOW)).toMatch(/took 1m$/);
    expect(runTimeText(run({ status: 'running', started_at: NOW / 1000 - 90 }), NOW)).toMatch(/running for 1m$/);
  });

  test(`a delayed delete says when it starts, only while that time is ahead (${FACTS.delayed})`, () => {
    expect(waitText(NOW / 1000 + 40, NOW, time)).toBe(`Does not start before ${time(NOW + 40_000)}`);
    expect(waitText(NOW / 1000 - 1, NOW, time)).toBeNull();
    expect(waitText(undefined, NOW, time)).toBeNull();
  });
});

describe('who started a run', () => {
  test(`a job the proxy queued names the proxy, not an admin (${FACTS.origin})`, () => {
    expect(startedByText({ origin: 'admin', started_by: 'quota' })).toBe('The proxy, for a quota check');
    expect(startedByText({ origin: 'admin', started_by: 'boot' })).toBe('The proxy, at start-up');
    expect(startedByText({ origin: 'admin', started_by: 'admin' })).toBe('Admin');
    expect(startedByText({ origin: 'file-browser', started_by: 'dana' })).toBe('File browser · dana');
  });

  test(`the kind filter offers every kind the list shows (${FACTS.kinds})`, () => {
    expect(kindChoices().map((c) => c.value)).toEqual(expect.arrayContaining(['verify', 'scan']));
  });
});

describe('notes', () => {
  test(`the row note is an error only on a failed job (${FACTS.note})`, () => {
    expect(runNote(run({ status: 'failed', last_error: 'listing failed.' }))).toEqual({ text: 'Listing failed', tone: 'bad' });
    expect(runNote(run({ status: 'queued', last_error: 'a write bucket is under maintenance' }))).toEqual({
      text: 'Note from the proxy: A write bucket is under maintenance',
      tone: 'neutral',
    });
    expect(runNote(run({ status: 'completed', last_error: 'source cleanup stopped by cancel' }))?.tone).toBe('warn');
    expect(runNote(run())).toBeNull();
  });

  test(`a paused or deferred rule run: only replication promises the next run goes on (${FACTS.ruleStops})`, () => {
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
  ] as const)(`%s %s → %j (${FACTS.remove})`, (kind, status, actions) => {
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

  test(`a running delete stops after its page; what it deleted stays deleted (${FACTS.deletePage})`, () => {
    const a = ask(run({ progress: { processed: 1200, bytes: 0, failed: 0, skipped: 0 } }));
    expect(a.title).toBe('Stop the Delete Job on releases?');
    expect(a.text).toBe(
      'The job stops after its current page of up to 1,000 objects. Objects it deleted stay deleted. As last read, it deleted 1,200 objects',
    );
  });

  test(`a waiting delayed delete names its time and changes no further object (${FACTS.delayed}; ${FACTS.cancelQueued})`, () => {
    const a = ask(run({ status: 'queued' }), NOW / 1000 + 30);
    expect(a.text).toBe(
      `The job waits: it does not start before ${time(NOW + 30_000)}. A stop that arrives while it waits ends it, and the job changes no further object. If the job starts first, it stops after its current page of up to 1,000 objects`,
    );
  });

  test('a waiting job: "for a worker" only when the page read that it has no start time', () => {
    expect(ask(run({ status: 'queued' }), undefined).text).toMatch(/^The job waits to start\. A stop/);
    expect(stopAsk(run({ status: 'queued' }), { notBefore: null, nowMs: NOW, time }).text).toMatch(/^The job waits for a worker\. A stop/);
    expect(ask(run({ kind: 'reencrypt', status: 'queued', detail: {} })).text).toMatch(/^The job waits to start\./);
  });

  test(`a move keeps the sources of a page with a failed copy (${FACTS.copyPage})`, () => {
    const a = ask(run({ kind: 'move', progress: { processed: 4, deleted: 4, bytes: 0, failed: 0, skipped: 0 } }));
    expect(a.text).toMatch(/A page with a failed copy keeps all its sources: those objects are in both places/);
    expect(a.text).toMatch(/As last read, it copied 4 objects to the destination and deleted 4 objects from the source$/);
  });

  test(`re-encrypt and backfill stop at the next check (${FACTS.phaseCheck})`, () => {
    expect(ask(run({ kind: 'reencrypt', detail: {} })).text).toBe(
      'The job stops at its next check. Objects it already processed stay as they are now, and the others stay as they were',
    );
  });

  test(`migrate before the flip: the last read can be old, so the text is a condition (${FACTS.migrate})`, () => {
    const a = ask(run({ kind: 'migrate', phase: 'copy', scope: { bucket: 'releases', target: 'aws-dr' }, detail: { delete_source: true } }));
    expect(a.title).toBe('Stop the Migration of releases?');
    expect(a.text).toBe(
      'If the stop arrives before the switch-over, the proxy deletes the copies this job made on backend aws-dr, and bucket releases stays on its current backend. A new migration then copies again from the start. If the switch-over has started, a stop does not undo it',
    );
  });

  test(`migrate after the flip: not undone; a stop in cleanup ends as completed (${FACTS.migrate})`, () => {
    const withDelete = ask(run({ kind: 'migrate', phase: 'cleanup', scope: { bucket: 'releases', target: 'aws-dr' }, detail: { delete_source: true } }));
    expect(withDelete.text).toBe(
      'The switch-over to backend aws-dr is done or under way, and a stop does not undo it. A stop ends the deletion of the old copies. Those not yet deleted stay on the old backend, and the job ends as completed with a note',
    );
    const noDelete = ask(run({ kind: 'migrate', phase: 'flip', scope: { bucket: 'releases', target: 'aws-dr' }, detail: { delete_source: false } }));
    expect(noDelete.text).toBe('The switch-over to backend aws-dr is done or under way, and a stop does not undo it');
  });

  test(`a rule run uses the reviewed rule texts (${FACTS.killRepl}; ${FACTS.killLc})`, () => {
    const r = ask(run({ kind: 'replication', id: 'replication:nightly#4', job_id: 'replication:nightly', run_id: 4 }));
    expect(r.title).toBe('Stop the Run of nightly?');
    expect(r.text).toMatch(/the next run goes on from where it stopped\. Only a run on this proxy instance stops$/);
    const l = ask(run({ kind: 'lifecycle', id: 'lifecycle:logs#2', job_id: 'lifecycle:logs', run_id: 2 }));
    expect(l.text).toMatch(/The run stops at the next object\. What it did stays, and the next run starts again from the first object/);
  });

  test(`Remove changes no object (${FACTS.remove})`, () => {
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

  test('an old rule link becomes the rule filter (the runs of that rule); a run link does not', () => {
    expect(oldRuleFilter('replication:nightly')).toBe('replication:nightly');
    expect(oldRuleFilter('lifecycle:logs')).toBe('lifecycle:logs');
    expect(oldRuleFilter('replication:nightly#3')).toBeNull();
    expect(oldRuleFilter('maintenance:7')).toBeNull();
  });

  test(`Remove goes only to a one-off id: on a rule id the same verb deletes the rule (${FACTS.removeRoute})`, () => {
    expect(canRemove('maintenance:7')).toBe(true);
    expect(canRemove('replication:nightly')).toBe(false);
    expect(canRemove('lifecycle:logs')).toBe(false);
  });

  test(`a rule run the page cannot find: older than what it reads, or gone (${FACTS.runsRead})`, () => {
    const ids = (from: number, count: number) => Array.from({ length: count }, (_, i) => ({ id: from - i }));
    expect(missingRuleRun(ids(500, RULE_RUNS_READ), 12).title).toBe('This Run Is Older Than the Page Reads');
    expect(missingRuleRun(ids(500, RULE_RUNS_READ), 12).description).toBe(
      'The page reads only the newest 100 runs of this rule, and this run is not among them. The proxy keeps up to 1,000 runs per rule, so it may still keep this one',
    );
    expect(missingRuleRun(ids(50, 40), 12).title).toBe('This Run Is No Longer Listed');
    expect(missingRuleRun(ids(500, RULE_RUNS_READ), 450).title).toBe('This Run Is No Longer Listed');
  });

  test(`the Failures group shows only where the proxy records failure rows (${FACTS.failureRows})`, () => {
    const p = (failed: number, skipped: number) => ({ processed: 0, bytes: 0, failed, skipped });
    expect(showsFailures({ kind: 'replication', progress: p(0, 4) })).toBe(false);
    expect(showsFailures({ kind: 'replication', progress: p(1, 0) })).toBe(true);
    expect(showsFailures({ kind: 'delete', progress: p(0, 2) })).toBe(true);
    expect(showsFailures({ kind: 'copy', progress: p(0, 2) })).toBe(false);
    // A re-encrypt keeps up to 100 rows of objects it adopted, outside `failed` (oneoffs.rs:671-684, maintenance/worker.rs:1860-1864).
    expect(showsFailures({ kind: 'reencrypt', progress: p(0, 0) })).toBe(true);
  });

  test('a rule run record maps the run counters', () => {
    const entry: JobRunEntry = {
      id: 3,
      triggered_by: 'scheduler',
      started_at: 100,
      finished_at: 160,
      status: 'completed',
      objects_scanned: 9,
      objects_processed: 4,
      objects_skipped: 5,
      objects_deleted: 1,
      bytes: 4096,
      errors: 0,
    };
    const r = ruleRunRecord(entry, 'replication:nightly', undefined);
    expect(r).toMatchObject({ id: 'replication:nightly#3', run_id: 3, kind: 'replication', name: 'nightly', origin: 'schedule' });
    expect(r.progress).toMatchObject({ processed: 4, skipped: 5, deleted: 1, failed: 0, bytes: 4096 });
  });

  test('a one-off read keeps the origin of the listed record', () => {
    const listed = run();
    const r = oneOffRecord({ ...listed, status: 'completed' }, listed);
    expect(r).toMatchObject({ status: 'completed', origin: 'file-browser', started_by: 'dana', job_id: 'maintenance:7' });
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

  test(`a delete job's failures also list kept objects (${FACTS.deleteCounts})`, () => {
    expect(failuresCaption({ kind: 'delete' })).toMatch(/kept because it changed/);
    expect(failuresCaption({ kind: 'copy' })).toBeUndefined();
    expect(failureObject({ bucket: 'releases', object_key: 'a.zip', dest_key: 'b/a.zip' })).toBe('releases/a.zip → b/a.zip');
    expect(failureObject({ object_key: '' })).toBe('the whole job');
  });

  test(`retention words and the runs read come from the server constants (${FACTS.retention}; ${FACTS.runsRead})`, () => {
    const rs = (file: string) => readFileSync(new URL(`../../../../../src/${file}`, import.meta.url), 'utf8');
    const days = (src: string, name: string) => Number(new RegExp(`${name}: i64 = (\\d+) \\* 86_400`).exec(src)?.[1]);
    const rules = rs('config_db/job_store/rules.rs');
    const oneOffDays = days(rs('config_db/job_store/oneoffs.rs'), 'ONEOFF_RETENTION_SECS');
    const noopDays = days(rules, 'RUN_NOOP_RETENTION_SECS');
    const perRule = Number(/RUN_HISTORY_MAX_PER_RULE: i64 = ([\d_]+);/.exec(rules)?.[1].replace(/_/g, ''));
    // Only the body of `job_runs`: the next handler has a clamp of its own.
    const body = /pub async fn job_runs\([\s\S]*?\n}\n/.exec(rs('api/admin/jobs.rs'))?.[0] ?? '';
    const read = Number(/\.clamp\(1, (\d+)\)/.exec(body)?.[1]);
    expect([oneOffDays, noopDays, perRule, read].every(Number.isFinite)).toBe(true);
    expect(RETENTION_NOTE).toBe(
      `The proxy keeps an ended one-off job for ${oneOffDays} days. It keeps up to ${perRule.toLocaleString('en-US')} runs per rule, and a rule run that changed and failed nothing for ${noopDays} days. The runs of a deleted rule are not listed`,
    );
    expect(RULE_RUNS_READ).toBe(read);
    expect(missingRuleRun([], 1).title).toBeTruthy();
    expect(missingRuleRun(Array.from({ length: read }, (_, i) => ({ id: 1000 - i })), 1).description).toContain(`up to ${perRule.toLocaleString('en-US')} runs per rule`);
  });
});
