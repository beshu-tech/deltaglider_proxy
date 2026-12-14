// Pure words and rules of the Jobs page on the new interface: the runs list, a run's detail, Stop and Remove.
// Server: api/admin/job_runs.rs (list), api/admin/jobs.rs (actions), config_db/job_store (status, retention). Facts: jobRunsView.test.ts.
import type { JobRunEntry, RunEntry, RunFilters } from '../adminApi';
import { isActiveJobStatus, kindLabel, parseJobId, phaseWord, scopeText, type JobRow } from '../jobsView';
import { NO_VALUE } from '../kit/logic';
import { isRuleRun, runFiltersFromQuery, runFiltersToQuery, runName, runOriginLabel, runSubject, runTitle, RUN_KIND_OPTIONS } from '../runsView';
import { formatBytes, formatDuration, relativeTime } from '../utils';
import { stopText } from './rulesView';

export type Tone = 'ok' | 'warn' | 'bad' | 'neutral';

const n = (v: number) => v.toLocaleString('en-US');
const objects = (v: number) => `${n(v)} ${v === 1 ? 'object' : 'objects'}`;
const capital = (t: string) => t.charAt(0).toUpperCase() + t.slice(1);

// ── The URL: filters and the open run ──

export interface JobsQuery {
  filters: RunFilters;
  /** The run whose detail is open: its id in the list (`maintenance:<n>`, `<kind>:<rule>#<run>`). */
  job: string | null;
}

/** The page state from the query string; unknown values are dropped (runsView.ts, as the classic page). */
export function parseJobsQuery(search: string): JobsQuery {
  const q: Record<string, string> = {};
  new URLSearchParams(search.startsWith('?') ? search.slice(1) : search).forEach((v, k) => {
    q[k] = v;
  });
  return { filters: runFiltersFromQuery(q), job: q.job || null };
}

/** The query values of a page state, for `withParams`: an empty filter removes its parameter. */
export function jobsParams(q: JobsQuery): Record<string, string | null> {
  const set = runFiltersToQuery(q.filters, q.job);
  return Object.fromEntries(['status', 'kind', 'rule', 'bucket', 'noop', 'job'].map((k) => [k, set[k] ?? null]));
}

export type StatusChoice = 'all' | 'active' | 'failed';
/** The status filter; "failed" also lists completed runs with failed objects (runs.rs runs_page). */
export const STATUS_CHOICES: Array<{ value: StatusChoice; label: string }> = [
  { value: 'all', label: 'Every status' },
  { value: 'active', label: 'Active: waiting, running or stopping' },
  { value: 'failed', label: 'Failed, or with failed objects' },
];

export const ALL = 'all';
/** The kind filter: the classic kinds plus verify and scan, which the list shows and the server filters (job_runs.rs:156-164). */
export function kindChoices(): Array<{ value: string; label: string }> {
  const extra = ['verify', 'scan'].filter((k) => !RUN_KIND_OPTIONS.some((o) => o.value === k)).map((k) => ({ value: k, label: kindLabel(k) }));
  return [{ value: ALL, label: 'Every kind' }, ...RUN_KIND_OPTIONS, ...extra];
}

/** The bucket filter: every bucket the proxy knows, and the one in the URL even when it is gone. */
export function bucketChoices(names: readonly string[], current: string | undefined): Array<{ value: string; label: string }> {
  const all = current && !names.includes(current) ? [...names, current] : [...names];
  return [{ value: ALL, label: 'Every bucket' }, ...all.map((b) => ({ value: b, label: b }))];
}

export function filtered(f: RunFilters): boolean {
  return Boolean(f.status || f.kind || f.bucket || f.rule);
}

/** The rule filter in words: "Replication rule nightly". */
export function ruleFilterText(rule: string): string {
  const p = parseJobId(rule);
  return p ? `${kindLabel(p.subsystem)} rule ${p.key}` : rule;
}

// ── One run in words ──

/** The status of a run, from the server's word only (status.rs RunStatus). */
export function runStatusWord(run: Pick<RunEntry, 'status' | 'kind' | 'phase' | 'progress'>): { text: string; tone: Tone } {
  switch (run.status) {
    case 'queued':
      return { text: 'Waiting to start', tone: 'neutral' };
    case 'running': {
      const phase = phaseWord(run.kind, run.phase);
      return { text: phase ? `Running: ${phase}` : 'Running', tone: 'neutral' };
    }
    case 'cancelling':
      return { text: 'Stopping', tone: 'neutral' };
    case 'cancelled':
      return { text: 'Stopped', tone: 'warn' };
    case 'paused':
      return { text: 'Stopped by a pause', tone: 'warn' };
    case 'deferred':
      return { text: 'Deferred by the proxy', tone: 'warn' };
    case 'completed':
      return run.progress.failed > 0 ? { text: `Completed, ${n(run.progress.failed)} failed`, tone: 'warn' } : { text: 'Completed', tone: 'ok' };
    case 'failed':
      return { text: 'Failed', tone: 'bad' };
    default:
      return { text: capital(String(run.status)), tone: 'neutral' };
  }
}

/** What a paused or deferred rule run means for the next run (replication/worker.rs settle_run, lifecycle/worker.rs settle_stopped). */
export function stoppedRunNote(run: Pick<RunEntry, 'status' | 'kind'>): string | null {
  if (!isRuleRun(run)) return null;
  const next = run.kind === 'replication' ? '. The next run continues from where this one stopped' : '';
  if (run.status === 'paused') return `A pause stopped this run before its end${next}`;
  if (run.status === 'deferred') return `The proxy stopped this run before its end, for example because a job held one of its buckets${next}`;
  return null;
}

/** Copy/move items whose destination is their own source (bulk_copy.rs:159, jobs.rs maintenance_job_view `in_place`). */
function inPlace(run: Pick<RunEntry, 'detail'>): number {
  const v = run.detail?.in_place;
  return typeof v === 'number' ? v : 0;
}

/** The counts of a run with the words of its kind; only counts that the server stored. */
export function runCountsText(run: Pick<RunEntry, 'kind' | 'progress' | 'detail'>): string {
  const p = run.progress;
  const parts: string[] = [];
  const add = (v: number | null | undefined, words: string) => {
    if (v) parts.push(`${n(v)} ${words}`);
  };
  switch (run.kind) {
    case 'replication':
      add(p.processed, 'copied');
      add(p.deleted, 'deleted on the destination');
      // Skipped: in sync, kept by skip-if-dest-exists, filtered out, or failed too often (planner.rs:28-43, driver.rs:327).
      add(p.skipped, 'skipped');
      break;
    case 'lifecycle':
      add(p.processed, 'acted on');
      add(p.deleted, 'deleted');
      add(p.not_due, 'not old enough yet');
      add(p.excluded, 'kept out by a filter');
      // not_due and excluded are parts of skipped (lifecycle/worker.rs:66-72); the rest has other causes.
      add(Math.max(0, p.skipped - (p.not_due ?? 0) - (p.excluded ?? 0)), p.not_due || p.excluded ? 'skipped for another reason' : 'skipped');
      break;
    case 'delete':
      add(p.processed, 'deleted');
      add(p.skipped, 'kept because they changed after the request');
      break;
    case 'copy':
      add(p.processed, 'copied');
      add(p.skipped, 'not copied: the destination held an object');
      add(inPlace(run), 'already in place');
      break;
    case 'move':
      add(p.processed, 'copied to the destination');
      add(p.deleted, 'deleted from the source');
      add(p.skipped, 'not moved: the destination held an object');
      add(inPlace(run), 'already in place');
      break;
    default:
      add(p.processed, 'processed');
      add(p.skipped, 'skipped');
  }
  add(p.failed, 'failed');
  return parts.length > 0 ? parts.join(', ') : 'No object counted';
}

/** How far an active run is: done of total when the server knows the total. */
export function runProgressText(run: Pick<RunEntry, 'status' | 'progress' | 'total'>): string | null {
  if (!isActiveJobStatus(run.status)) return null;
  const p = run.progress;
  const done = p.processed + p.skipped + p.failed;
  const total = run.total ?? p.total;
  if (total != null) return `${n(done)} of ${objects(total)} so far`;
  return `${objects(done)} so far`;
}

/** When the run started and how long it took or takes. */
export function runTimeText(run: Pick<RunEntry, 'status' | 'started_at' | 'finished_at' | 'created_at'>, nowMs: number): string {
  if (!run.started_at) return run.created_at ? `Created ${relativeTime(run.created_at * 1000, { now: nowMs })}` : 'Not started';
  const started = `Started ${relativeTime(run.started_at * 1000, { now: nowMs })}`;
  const end = run.finished_at ?? (isActiveJobStatus(run.status) ? nowMs / 1000 : null);
  if (end === null) return started;
  const took = formatDuration(Math.max(0, end - run.started_at));
  return run.finished_at ? `${started}, took ${took}` : `${started}, running for ${took}`;
}

/** The heading of a run: its kind and what tells it from the next (runsView.runTitle). */
export function runHeading(run: RunEntry): string {
  return `${kindLabel(run.kind)} · ${runTitle(run)}`;
}

/** The subject line under the heading, or null. */
export function runSubjectText(run: RunEntry): string | null {
  return runSubject(run) || null;
}

/** Origins of one-offs that the proxy queues itself; the server lists them as `admin` (job_runs.rs:62-69, 261). */
const PROXY_ORIGINS: Record<string, string> = { quota: 'The proxy, for a quota check', boot: 'The proxy, at start-up' };

/** Who or what started the run. */
export function startedByText(run: Pick<RunEntry, 'origin' | 'started_by'>): string {
  if (run.origin === 'admin' && run.started_by && PROXY_ORIGINS[run.started_by]) return PROXY_ORIGINS[run.started_by];
  return run.origin ? runOriginLabel(run) : NO_VALUE;
}

export function scopeLine(run: Pick<RunEntry, 'scope'>): string {
  return scopeText(run.scope) || NO_VALUE;
}

export function dataText(run: Pick<RunEntry, 'progress'>): string {
  return formatBytes(run.progress.bytes);
}

/**
 * The note the proxy stored on a one-off (`last_error` is the row's note, jobs.rs maintenance_job_view): the error of
 * a failed job, why a waiting job waits, or how a migrate's clean-up ended. Its tone follows the status.
 */
export function runNote(run: Pick<RunEntry, 'status' | 'last_error'>): { text: string; tone: Tone } | null {
  if (!run.last_error) return null;
  const text = capital(run.last_error.trim().replace(/\.$/, ''));
  if (run.status === 'failed') return { text, tone: 'bad' };
  return { text: `Note from the proxy: ${text}`, tone: run.status === 'completed' ? 'warn' : 'neutral' };
}

/** A queued job that waits for a time (`not_before`, objects.rs get_bulk_job): a delayed delete, or a job its bucket held. */
export function waitText(notBefore: number | null | undefined, nowMs: number, time: (ms: number) => string): string | null {
  if (!notBefore || notBefore * 1000 <= nowMs) return null;
  return `Does not start before ${time(notBefore * 1000)}`;
}

// ── Actions ──

export type RunAction = 'stop' | 'remove';

/** Remove only of a one-off: `delete` on a rule id deletes the rule itself (jobs.rs:134-136). */
export function canRemove(jobId: string): boolean {
  return jobId.startsWith('maintenance:');
}

/** Stop while a run is active (a rule run only while it runs); Remove of an ended one-off (jobs.rs route, runsView.runActions). */
export function runActions(run: Pick<RunEntry, 'kind' | 'status'>): RunAction[] {
  if (isRuleRun(run)) return run.status === 'running' ? ['stop'] : [];
  if (!isActiveJobStatus(run.status)) return ['remove'];
  return run.status === 'cancelling' ? [] : ['stop'];
}

/** The verb of Stop: a rule run, a migration, or another job. */
export function stopVerb(run: Pick<RunEntry, 'kind'>): string {
  if (isRuleRun(run)) return 'Stop Run';
  return run.kind === 'migrate' ? 'Stop Migration' : 'Stop Job';
}

const MIGRATE_PRE_FLIP = new Set(['stage', 'copy', 'verify']);

/** The objects a run already changed, in its kind's words, as the last read said; null when none. */
function doneSoFar(run: Pick<RunEntry, 'kind' | 'progress'>): string | null {
  const p = run.progress;
  if (run.kind === 'move') {
    if (!p.processed && !p.deleted) return null;
    return `As last read, it copied ${objects(p.processed)} to the destination and deleted ${objects(p.deleted ?? 0)} from the source`;
  }
  if (!p.processed) return null;
  const verb = run.kind === 'delete' ? 'deleted' : run.kind === 'copy' ? 'copied' : 'processed';
  return `As last read, it ${verb} ${objects(p.processed)}`;
}

/** What one page of a browser job is, and what stays when it stops (delete.rs:286-288, bulk_copy.rs:46, 171-190). */
function pageStop(kind: string): string {
  if (kind === 'delete') return 'The job stops after its current page of up to 1,000 objects. Objects it deleted stay deleted';
  if (kind === 'copy') return 'The job stops after its current page of up to 500 objects. The copies it made stay at the destination';
  if (kind === 'move')
    return 'The job stops after its current page of up to 500 objects. A page deletes its sources only after every copy of the page landed, so objects already moved stay at the destination. A page with a failed copy keeps all its sources: those objects are in both places';
  return '';
}

/**
 * The confirmation of Stop: what the proxy does and what stays, from the server's facts per kind and state
 * (jobRunsView.test.ts FACTS). `notBefore`: a queued job's start time (unix seconds); null = read, none; undefined = not known.
 */
export function stopAsk(run: RunEntry, opts: { notBefore?: number | null; nowMs: number; time: (ms: number) => string }): { title: string; text: string } {
  const name = runName(run);
  if (isRuleRun(run)) return { title: `Stop the Run of ${name}?`, text: stopText(run.kind as 'replication' | 'lifecycle') };
  const lines: string[] = [];
  if (run.kind === 'migrate') {
    const target = run.scope.target ? `backend ${run.scope.target}` : 'the target backend';
    const preFlip = run.phase == null || MIGRATE_PRE_FLIP.has(run.phase);
    if (preFlip) {
      // The phase is from the last read: the switch-over can start before the stop arrives.
      lines.push(
        `If the stop arrives before the switch-over, the proxy deletes the copies this job made on ${target}, and bucket ${name} stays on its current backend. A new migration then copies again from the start. If the switch-over has started, a stop does not undo it`,
      );
    } else {
      lines.push(`The switch-over to ${target} is done or under way, and a stop does not undo it`);
      if (run.detail?.delete_source === true)
        lines.push('A stop ends the deletion of the old copies. Those not yet deleted stay on the old backend, and the job ends as completed with a note');
    }
    return { title: `Stop the Migration of ${name}?`, text: lines.join('. ') };
  }
  const browser = run.kind === 'delete' || run.kind === 'copy' || run.kind === 'move';
  if (run.status === 'queued') {
    const wait = waitText(opts.notBefore, opts.nowMs, opts.time);
    if (wait) lines.push(`The job waits: it ${wait.charAt(0).toLowerCase()}${wait.slice(1)}`);
    else lines.push(opts.notBefore === undefined ? 'The job waits to start' : 'The job waits for a worker');
    lines.push('A stop that arrives while it waits ends it, and the job changes no further object');
    lines.push(browser ? `If the job starts first, it stops after its current page of up to ${run.kind === 'delete' ? '1,000' : '500'} objects` : 'If the job starts first, it stops at its next check');
  } else if (browser) {
    lines.push(pageStop(run.kind));
  } else if (run.kind === 'verify' || run.kind === 'scan') {
    lines.push('The job stops at its next check. It only reads: it changes no object');
  } else {
    lines.push('The job stops at its next check. Objects it already processed stay as they are now, and the others stay as they were');
  }
  const done = doneSoFar(run);
  if (done) lines.push(done);
  const what = run.kind === 'delete' ? 'Delete' : run.kind === 'copy' ? 'Copy' : run.kind === 'move' ? 'Move' : kindLabel(run.kind);
  return { title: `Stop the ${what} Job on ${name}?`, text: lines.join('. ') };
}

/** Remove of an ended one-off: the record goes, no object changes (maintenance.rs delete_finished_job, oneoffs.rs:511-527). */
export function removeAsk(run: RunEntry): { title: string; text: string } {
  return {
    title: `Remove This ${kindLabel(run.kind)} Job From the List?`,
    text: 'The proxy deletes the record of this job and of its failures. It changes no object',
  };
}

// ── The record of one run, from a read that is not the list ──

/** A one-off read by id (`GET /jobs/maintenance:<n>`): the list fields it lacks come from the last listed record. */
export function oneOffRecord(row: JobRow, base: RunEntry | undefined): RunEntry {
  return { ...base, ...row, job_id: row.id, origin: base?.origin ?? '', started_by: base?.started_by };
}

/** A rule run read from its rule's runs (`GET /jobs/<rule>/runs`), on top of the last listed record. */
export function ruleRunRecord(entry: JobRunEntry, jobId: string, base: RunEntry | undefined): RunEntry {
  const p = parseJobId(jobId);
  const kind = p?.subsystem ?? 'replication';
  return {
    id: `${jobId}#${entry.id}`,
    job_id: jobId,
    run_id: entry.id,
    kind,
    name: p?.key ?? jobId,
    scope: base?.scope ?? { bucket: '' },
    trigger: base?.trigger ?? (kind === 'replication' ? 'continuous' : 'scheduled'),
    origin: entry.triggered_by === 'scheduler' ? 'schedule' : entry.triggered_by,
    status: entry.status,
    progress: {
      processed: entry.objects_processed,
      skipped: entry.objects_skipped,
      failed: entry.errors,
      bytes: entry.bytes,
      deleted: entry.objects_deleted ?? null,
      excluded: entry.objects_excluded ?? null,
      not_due: entry.objects_not_due ?? null,
    },
    started_at: entry.started_at,
    finished_at: entry.finished_at ?? null,
    failed_total: entry.errors,
    detail: base?.detail ?? {},
  };
}

/** The job id and the rule run number of a run id (`replication:r1#12`), or the one-off id itself. */
export function splitRunId(id: string): { jobId: string; runId: number | null } {
  const hash = id.lastIndexOf('#');
  if (hash < 0) return { jobId: id, runId: null };
  const runId = Number(id.slice(hash + 1));
  return Number.isInteger(runId) && runId > 0 ? { jobId: id.slice(0, hash), runId } : { jobId: id, runId: null };
}

/** An old link to a rule (`jobs?job=replication:r1`): the rule filter that lists its runs, or null. */
export function oldRuleFilter(job: string): string | null {
  if (job.includes('#')) return null;
  const sub = parseJobId(job)?.subsystem;
  return sub === 'replication' || sub === 'lifecycle' ? job : null;
}

/** The runs of one rule the page can read: `GET /jobs/<rule>/runs` gives at most this many (jobs.rs:845). */
export const RULE_RUNS_READ = 100;
/** The runs the proxy keeps per rule (rules.rs:104). */
const RULE_RUNS_KEPT = 1_000;

/** A rule run that the page did not find among the runs it read: older than they are, or gone. */
export function missingRuleRun(runs: ReadonlyArray<{ id: number }>, runId: number): { older: boolean; title: string; description: string } {
  const oldest = runs.length > 0 ? Math.min(...runs.map((r) => r.id)) : Infinity;
  if (runs.length >= RULE_RUNS_READ && runId < oldest)
    return {
      older: true,
      title: 'This Run Is Older Than the Page Reads',
      description: `The page reads only the newest ${RULE_RUNS_READ} runs of this rule, and this run is not among them. The proxy keeps up to ${n(RULE_RUNS_KEPT)} runs per rule, so it may still keep this one`,
    };
  return {
    older: false,
    title: 'This Run Is No Longer Listed',
    description: 'The proxy does not list it now, so this page cannot tell its state. Its rule was deleted, or the proxy no longer keeps it',
  };
}

/** The Failures group: failed objects, a delete job's kept objects, a re-encrypt's adopted ones; other skips have no row (delete.rs:479-490). */
export function showsFailures(run: Pick<RunEntry, 'kind' | 'progress'>): boolean {
  // A re-encrypt also keeps rows of objects it adopted, which `failed` does not count (oneoffs.rs:671-684).
  return run.progress.failed > 0 || (run.kind === 'delete' && run.progress.skipped > 0) || run.kind === 'reencrypt';
}

/** The failures caption of a delete job: the kept objects show there too (delete.rs:479-490). */
export function failuresCaption(run: Pick<RunEntry, 'kind'>): string | undefined {
  return run.kind === 'delete' ? 'A delete job also lists here each object it kept because it changed after the request' : undefined;
}

/** One failure: the object (and where it was to go), in one line. */
export function failureObject(f: { bucket?: string | null; object_key: string; dest_key?: string | null }): string {
  const obj = `${f.bucket ? `${f.bucket}/` : ''}${f.object_key || 'the whole job'}`;
  return f.dest_key && f.dest_key !== f.object_key ? `${obj} → ${f.dest_key}` : obj;
}

/** Page notes: this instance's jobs only (jobs DB node-local, jobs.rs:1086-1090), and how long the proxy keeps them. */
export const INSTANCE_NOTE = 'Each proxy instance keeps its own jobs: this list shows the jobs of this instance, and Stop reaches only them';
export const RETENTION_NOTE = `The proxy keeps an ended one-off job for 90 days. It keeps up to ${n(RULE_RUNS_KEPT)} runs per rule, and a rule run that changed and failed nothing for 30 days. The runs of a deleted rule are not listed`;
