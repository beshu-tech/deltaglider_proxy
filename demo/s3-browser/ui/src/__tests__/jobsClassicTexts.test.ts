import { readFileSync } from 'node:fs';
import { expect, test } from 'vitest';
import type { RunEntry } from '../adminApi';
import { cancelConfirm, removeConfirm, stopDoneText } from '../components/jobs/stopTexts';
import { killRunText, runEndedMessage, type JobRow } from '../jobsView';
import { removeAsk, stopAsk } from '../next/jobRunsView';
import { citeProblems, fact } from '../test/serverFacts';
import { formatClock } from '../dateTime';

/** The server facts of the stop texts of the classic Jobs and Rules pages. */
const FACTS = {
  killRepl: fact('a kill of a replication run is read once a second, drops the transfers in flight, and keeps the cursor', ['replication/worker/driver.rs', 'let mut kill_tick = tokio::time::interval(std::time::Duration::from_secs(1));'], ['replication/worker/driver.rs', '_ = kill_tick.tick() => {'], ['replication/worker.rs', '!i.killed && !i.stopped_paused && !i.stopped_deferred && !i.hit_fatal_error && !i.truncated;']),
  killLc: fact('a lifecycle kill is read every 250 ms, stops at the next object and drops the cursor', ['lifecycle/worker.rs', 'const STOP_POLL: std::time::Duration = std::time::Duration::from_millis(250);'], ['lifecycle/worker.rs', 'Stop::Cancelled => {']),
  cancelQueued: fact('a cancel of a queued one-off settles it `cancelled` at once; a running one turns `cancelling`', ['config_db/job_store/oneoffs.rs', 'return Ok(CancelOutcome::CancelledImmediately);'], ['config_db/job_store/status.rs', '(S::Running, E::Cancel) => Some(S::Cancelling),']),
  deferredCursor: fact('a deferred replication run keeps its cursor; a lifecycle run with retain-newest keeps none', ['replication/worker.rs', '!i.killed && !i.stopped_paused && !i.stopped_deferred && !i.hit_fatal_error && !i.truncated;'], ['lifecycle/worker.rs', 'async fn run_or_preview_retain_newest(']),
};

test('the facts of the texts hold', () => {
  expect(citeProblems(FACTS)).toEqual([]);
});

const row = (over: Partial<JobRow> = {}): JobRow => ({
  id: 'maintenance:7', kind: 'delete', name: 'releases', scope: { bucket: 'releases' }, trigger: 'oneoff', status: 'running',
  progress: { processed: 0, bytes: 0, failed: 0, skipped: 0 }, detail: {}, ...over,
});

test(`Kill Run: replication drops the transfers in flight and goes on from its cursor (${FACTS.killRepl.says})`, () => {
  const t = killRunText('replication');
  expect(t).toContain('within about a second');
  expect(t).toContain('Transfers in progress are cancelled');
  expect(t).toContain('the next run goes on from where it stopped');
  expect(t).not.toContain('stop immediately');
});

test(`Kill Run: lifecycle stops at the next object and starts again (${FACTS.killLc.says})`, () => {
  const t = killRunText('lifecycle');
  expect(t).toContain('stops at the next object');
  expect(t).toContain('starts again from the first object');
  expect(t).not.toContain('Transfers in progress');
});

test('Cancel asks with stopAsk of the new page, under the classic title', () => {
  for (const r of [row(), row({ kind: 'migrate', phase: 'copy' }), row({ kind: 'migrate', phase: 'cleanup' }), row({ kind: 'reencrypt' }), row({ kind: 'move', status: 'queued', not_before: 2_000_000_000 })]) {
    const ask = cancelConfirm(r, 1_700_000_000_000);
    const run: RunEntry = { job_id: r.id, origin: '', ...r };
    expect(ask.content).toBe(`${stopAsk(run, { notBefore: r.not_before ?? null, nowMs: 1_700_000_000_000, time: (ms) => formatClock(ms) }).text}.`);
    expect(ask.content).not.toContain('safe point');
  }
  expect(cancelConfirm(row({ kind: 'migrate', phase: 'copy' })).content).toContain('If the stop arrives before the switch-over');
  expect(cancelConfirm(row({ kind: 'migrate', phase: 'copy' })).title).toBe('Cancel the migration of "releases"?');
});

test('Remove asks with removeAsk of the new page', () => {
  const r = row({ status: 'completed' });
  expect(removeConfirm(r)).toBe(`${removeAsk({ job_id: r.id, origin: '', ...r }).text}.`);
});

test(`the toast after a cancel follows the answer of the proxy (${FACTS.cancelQueued.says})`, () => {
  expect(stopDoneText({ status: 'cancelled' }, 'job')).toBe('Stopped. The job was waiting, so it ended before it changed any further object.');
  expect(stopDoneText({ status: 'cancelling' }, 'job')).toBe('The proxy is stopping the job.');
  expect(stopDoneText({ killing: true }, 'run')).toBe('The proxy is stopping the run.');
});

test(`a deferred rule run says it goes on only for replication (${FACTS.deferredCursor.says})`, () => {
  const text = (kind: string) => runEndedMessage(row({ kind, status: 'deferred', name: 'r', trigger: 'scheduled' }) as JobRow).text;
  expect(text('replication')).toContain('the next run goes on from there');
  expect(text('lifecycle')).not.toContain('goes on');
  expect(text('lifecycle')).toContain('stopped the run before its end');
});

test('the classic panels carry no false stop text', () => {
  const read = (f: string) => readFileSync(new URL(`../components/${f}`, import.meta.url), 'utf8');
  for (const f of ['jobs/JobsPanel.tsx', 'jobs/RulesPanel.tsx', 'jobs/JobDrawer.tsx', 'BucketCard.tsx']) {
    expect(read(f), f).not.toMatch(/stop immediately|safe point|aborts in-flight|nothing has switched over/);
  }
});
