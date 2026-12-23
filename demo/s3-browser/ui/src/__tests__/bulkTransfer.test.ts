import assert from 'node:assert/strict';
import { test } from 'vitest';
import { MAX_REPORTED_FAILURES } from '../bulkBatches';
import {
  bulkTransferOutcomeMessage,
  runTransferJob,
  transferPlanError,
  type BulkTransferOutcome,
  type TransferJobApi,
} from '../bulkTransfer';
import type { BulkJob, TransferJobRequest } from '../adminApi/bulkObjects';
import type { MaintenanceJobView } from '../maintenanceStatus';

// Bulk copy and move go to the server as ONE job of the whole selection;
// the browser follows the job to its end.

const items = (n: number) => Array.from({ length: n }, (_, i) => ({ source: `src/${i}.zip`, relative: `${i}.zip` }));
const target = { sourceBucket: 'releases', destBucket: 'releases', destPrefix: 'old/' };

const view = (over: Partial<MaintenanceJobView>): MaintenanceJobView => ({
  id: 4,
  kind: 'copy',
  bucket: 'releases',
  status: 'running',
  phase: 'copying',
  objects_total: null,
  objects_done: 0,
  objects_skipped: 0,
  objects_failed: 0,
  bytes_done: 0,
  percent: null,
  triggered_by: 'dana',
  created_at: 0,
  started_at: 1,
  finished_at: null,
  ...over,
});

/** A job API that answers `reads` in order and records every request. */
function fakeApi(reads: BulkJob[]) {
  const calls: { started: TransferJobRequest[]; cancels: number; reads: number } = { started: [], cancels: 0, reads: 0 };
  const api: TransferJobApi = {
    start: async (_action, req) => {
      calls.started.push(req);
      return { job_id: 4, id: 'maintenance:4' };
    },
    get: async () => reads[Math.min(calls.reads++, reads.length - 1)],
    cancel: async () => {
      calls.cancels += 1;
    },
    wait: async () => {},
  };
  return { api, calls };
}

test('ONE job of every item, each with no_overwrite, and replace only where the user allowed it', async () => {
  const { api, calls } = fakeApi([{ job: view({ status: 'completed', objects_done: 3 }), failures: [] }]);
  await runTransferJob('copy', items(3), target, new Set(['src/1.zip']), api);
  assert.equal(calls.started.length, 1);
  assert.deepEqual(calls.started[0], {
    source_bucket: 'releases',
    dest_bucket: 'releases',
    dest_prefix: 'old/',
    items: [
      { source_key: 'src/0.zip', relative: '0.zip' },
      { source_key: 'src/1.zip', relative: '1.zip', replace: true },
      { source_key: 'src/2.zip', relative: '2.zip' },
    ],
    no_overwrite: true,
  });
});

test('progress follows the job, and the outcome is what the job counted', async () => {
  const progress: unknown[] = [];
  const { api } = fakeApi([
    { job: view({ objects_done: 500 }), failures: [] },
    { job: view({ objects_done: 1000, objects_skipped: 1 }), failures: [] },
    { job: view({ status: 'completed', objects_done: 1200, objects_skipped: 1 }), failures: [] },
  ]);
  const outcome = await runTransferJob('copy', items(1201), target, new Set(), api, { onProgress: (p) => progress.push(p) });
  assert.deepEqual(progress, [
    { done: 500, went: 500 },
    { done: 1001, went: 1000 },
    { done: 1201, went: 1200 },
  ]);
  assert.deepEqual(outcome, {
    action: 'copy', total: 1201, succeeded: 1200, failed: 0, deleted: 0, failures: [], cancelled: false, skipped: 1,
  });
});

test('a move counts the removed sources: a page with a failed copy keeps all of its own', async () => {
  const { api } = fakeApi([
    {
      job: view({ kind: 'move', status: 'completed', objects_done: 1499, objects_failed: 1, objects_deleted: 1000 }),
      failures: [{ key: 'src/500.zip', detail: 'old/500.zip', error: 'quota exceeded.' }],
    },
  ]);
  const outcome = await runTransferJob('move', items(1500), target, new Set(), api);
  assert.equal(outcome.deleted, 1000);
  assert.deepEqual(outcome.failures, [{ source_key: 'src/500.zip', dest_key: 'old/500.zip', error: 'quota exceeded.' }]);
  assert.deepEqual(bulkTransferOutcomeMessage(outcome), {
    type: 'warning',
    text: '1,000 of 1,500 objects moved. 1 failed, for example src/500.zip: Quota exceeded. 499 copied objects also stay in the source folder. A page of objects with a failed copy keeps all its sources.',
  });
});

test('the kept failures are capped', async () => {
  const failures = Array.from({ length: 100 }, (_, i) => ({ key: `src/${i}.zip`, detail: `old/${i}.zip`, error: 'AccessDenied' }));
  const { api } = fakeApi([{ job: view({ status: 'completed', objects_done: 1400, objects_failed: 100 }), failures }]);
  const outcome = await runTransferJob('copy', items(1500), target, new Set(), api);
  assert.equal(outcome.failed, 100);
  assert.equal(outcome.failures.length, MAX_REPORTED_FAILURES);
});

test('cancel asks the server once and follows the job until it stops', async () => {
  const ctl = new AbortController();
  const { api, calls } = fakeApi([
    { job: view({ kind: 'move', objects_done: 500, objects_deleted: 500 }), failures: [] },
    { job: view({ kind: 'move', status: 'cancelling', objects_done: 500, objects_deleted: 500 }), failures: [] },
    { job: view({ kind: 'move', status: 'cancelled', objects_done: 500, objects_deleted: 500 }), failures: [] },
  ]);
  const outcome = await runTransferJob('move', items(1201), target, new Set(), api, {
    signal: ctl.signal,
    onProgress: () => ctl.abort(),
  });
  assert.equal(calls.cancels, 1);
  assert.deepEqual(outcome, {
    action: 'move', total: 1201, succeeded: 500, failed: 0, deleted: 500, failures: [], cancelled: true,
  });
});

test('a job that failed with no failed item rejects: its user lost the rights', async () => {
  const { api } = fakeApi([{ job: view({ status: 'failed', objects_done: 500 }), failures: [] }]);
  await assert.rejects(
    runTransferJob('copy', items(1201), target, new Set(), api),
    /The copy job stopped after 500 of 1,201 objects\. An administrator sees why on the Jobs page\./,
  );
});

test('the whole plan is checked before the job starts', () => {
  const plan = [
    { source: 'builds/a/x.zip', relative: 'a/x.zip' },
    { source: 'builds/b/x.zip', relative: 'b/x.zip' },
  ];
  assert.equal(transferPlanError(plan, 'releases', 'releases', 'old/'), null);
  assert.equal(transferPlanError(plan, 'releases', 'archive', ''), null);
  assert.equal(
    transferPlanError([...plan, { source: 'other/x.zip', relative: 'a/x.zip' }], 'releases', 'archive', 'old/'),
    '1 destination key would receive two objects, for example old/a/x.zip; narrow the selection.',
  );
  // builds/a/ into builds/: each item lands on its own source (a no-op the server skips)…
  assert.equal(transferPlanError(plan, 'releases', 'releases', 'builds/'), null);
  // …but builds/a/ into itself puts builds/a/x.zip on builds/a/a/x.zip, another selected object.
  const nested = [{ source: 'builds/a/a/x.zip', relative: 'a/a/x.zip' }, { source: 'builds/a/x.zip', relative: 'a/x.zip' }];
  assert.equal(
    transferPlanError(nested, 'releases', 'releases', 'builds/a/'),
    'The destination builds/a/a/x.zip is also a selected source, so it would be overwritten before it is copied. Is the destination inside the selection?',
  );
  // Another bucket: no source is overwritten.
  assert.equal(transferPlanError(nested, 'releases', 'archive', 'builds/a/'), null);
});

test('the report after a run', () => {
  const copy: BulkTransferOutcome = {
    action: 'copy', total: 1201, succeeded: 1201, failed: 0, deleted: 0, failures: [], cancelled: false,
  };
  const move: BulkTransferOutcome = { ...copy, action: 'move', deleted: 1201 };
  assert.deepEqual(bulkTransferOutcomeMessage(copy), { type: 'success', text: '1,201 objects copied' });
  assert.deepEqual(bulkTransferOutcomeMessage(move), { type: 'success', text: '1,201 objects moved' });
  assert.deepEqual(bulkTransferOutcomeMessage({ ...copy, total: 1, succeeded: 1 }), { type: 'success', text: '1 object copied' });
  assert.deepEqual(bulkTransferOutcomeMessage({ ...copy, total: 0, succeeded: 0 }), { type: 'info', text: 'Nothing to copy.' });
  assert.deepEqual(bulkTransferOutcomeMessage({ ...move, succeeded: 0, deleted: 0, cancelled: true }), {
    type: 'info',
    text: 'Move cancelled. Nothing was moved.',
  });
  assert.deepEqual(bulkTransferOutcomeMessage({ ...copy, succeeded: 500, cancelled: true }), {
    type: 'info',
    text: 'Copy stopped. 500 of 1,201 objects copied.',
  });
  assert.deepEqual(
    bulkTransferOutcomeMessage({
      ...copy,
      succeeded: 1200,
      failed: 1,
      failures: [{ source_key: 'a/b.zip', dest_key: 'old/b.zip', error: 'AccessDenied' }],
    }),
    { type: 'warning', text: '1,200 of 1,201 objects copied. 1 failed, for example a/b.zip: You do not have permission to do this. Ask an administrator for access.' },
  );
  // A move whose sources were not all removed (one changed during the copy) says so.
  assert.deepEqual(bulkTransferOutcomeMessage({ ...move, deleted: 1200 }), {
    type: 'warning',
    text: '1,200 of 1,201 objects moved. 1 copied object also stays in the source folder.',
  });
  // A move onto itself (two names of one storage) deletes no source: the
  // item already is at the destination, not "kept in the source folder".
  const self = { ...move, total: 1, succeeded: 1, deleted: 0, inPlace: 1 };
  assert.deepEqual(bulkTransferOutcomeMessage(self), {
    type: 'info',
    text: '1 object moved. 1 object already was at the destination.',
  });
  assert.deepEqual(bulkTransferOutcomeMessage({ ...move, deleted: 1199, inPlace: 1 }), {
    type: 'warning',
    text: '1,200 of 1,201 objects moved. 1 copied object also stays in the source folder. 1 object already was at the destination.',
  });
});

test('a move adds up the items already at their destination', async () => {
  const { api } = fakeApi([
    { job: view({ kind: 'move', status: 'completed', objects_done: 2, objects_deleted: 1, objects_in_place: 1 }), failures: [] },
  ]);
  const outcome = await runTransferJob('move', items(2), target, new Set(), api);
  assert.equal(outcome.inPlace, 1);
  assert.equal(bulkTransferOutcomeMessage(outcome).type, 'info');
});
