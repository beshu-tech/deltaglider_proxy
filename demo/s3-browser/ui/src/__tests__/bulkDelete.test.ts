import assert from 'node:assert/strict';
import { test, vi } from 'vitest';
import { bulkDeleteConfirm, deleteJobMessage, followDeleteJob } from '../bulkDelete';
import type { BulkJob } from '../adminApi/bulkObjects';
import { ApiError } from '../errorHandling';

// A bulk delete counts the selection in the browser, asks with the exact
// number, then starts a server job (it survives closing the tab). These are
// the words of the confirmation and of the start.

test('the message after the start, a cancel, or an empty selection', () => {
  assert.deepEqual(deleteJobMessage({ total: 12_346, cancelled: false, failed: 0, jobId: 7 }), {
    type: 'info',
    text: 'Deleting 12,346 objects on the server. You can close this tab: the bucket shows the progress.',
  });
  // A cancelled confirmation shows no toast (UX harvest D19).
  assert.equal(deleteJobMessage({ total: 0, cancelled: true, failed: 0 }), null);
  assert.deepEqual(deleteJobMessage({ total: 0, cancelled: false, failed: 0 }), {
    type: 'info',
    text: 'Nothing to delete.',
  });
});

test('the target line of a delete confirmation is its own field: a name, not a sentence', () => {
  const plan = bulkDeleteConfirm({ objects: 1, folders: 0, files: 1 }, { kind: 'Object', name: 'a.txt' });
  assert.equal(plan.target, 'Object a.txt');
  assert.deepEqual(plan.body, ['This cannot be undone.']);
});

test('the delete confirmation gives the exact count, and explains a large delete', () => {
  assert.deepEqual(bulkDeleteConfirm({ objects: 2, folders: 0, files: 2 }), {
    title: 'Delete 2 objects permanently?',
    body: ['This cannot be undone.'],
    okText: 'Delete',
  });
  assert.deepEqual(bulkDeleteConfirm({ objects: 1_201, folders: 1, files: 1 }), {
    title: 'Delete 1,201 objects permanently?',
    body: ['You selected 1 folder and 1 object. With everything inside the folder, that is 1,201 objects. This cannot be undone.'],
    okText: 'Delete',
  });
  const large = bulkDeleteConfirm({ objects: 230_412, folders: 2, files: 0 });
  assert.equal(large.title, 'Delete 230,412 objects permanently?');
  assert.equal(large.body[0], 'You selected 2 folders. With everything inside the folders, that is 230,412 objects. This cannot be undone.');
  assert.match(large.body[1], /It runs on the server, so you can close this tab\./);
  assert.equal(large.body[2], 'Cancel stops it after the page in flight. Objects deleted before that stay deleted.');
  assert.equal(large.okText, 'Delete 230,412 objects', 'a large delete names the count on its button');
});

// R1-03 / R1-04: the delete question names what it deletes, not the folder around it.
import { deleteTarget } from '../bulkDelete';
import { folderRowKey, objectRowKey, parseRowKey } from '../rowKey';

const ids = (...keys: ReturnType<typeof objectRowKey>[]) => keys.map(parseRowKey);

test('the delete target names the one selected folder or object with its path', () => {
  assert.deepEqual(deleteTarget(ids(folderRowKey('debug/builds/')), 'beshu'), { kind: 'Folder', name: 'beshu/debug/builds/' });
  assert.deepEqual(deleteTarget(ids(objectRowKey('debug/a.zip')), 'beshu'), { kind: 'Object', name: 'beshu/debug/a.zip' });
  assert.deepEqual(deleteTarget(ids(objectRowKey('a.zip'))), { kind: 'Object', name: 'a.zip' });
});

test('the delete target of a larger selection lists three names and counts the rest', () => {
  const many = ids(folderRowKey('x/a/'), objectRowKey('x/b'), objectRowKey('x/c'), objectRowKey('x/d'), objectRowKey('x/e'));
  assert.deepEqual(deleteTarget(many, 'b'), { kind: 'Selection', name: 'b/x/a/, b/x/b, b/x/c and 2 more' });
  assert.deepEqual(deleteTarget(many.slice(0, 2), 'b'), { kind: 'Selection', name: 'b/x/a/ and b/x/b' });
});

// R18-1: a started delete ends with its own result, with the same words as the next UI.
const view = (job: Partial<BulkJob['job']>, failures: BulkJob['failures'] = []): BulkJob => ({
  job: { status: 'completed', objects_done: 0, objects_failed: 0, objects_skipped_changed: 0, ...job } as BulkJob['job'],
  failures,
});
const api = (...views: BulkJob[]) => {
  const rest = [...views];
  return { get: async () => rest.shift() ?? views[views.length - 1], wait: async () => {} };
};

test('a refused delete says how many failed and why, as the next UI does', async () => {
  const end = await followDeleteJob(5, 1, api(view({ status: 'failed', objects_failed: 1 }, [{ key: 'releases/a.bin', detail: null, error: 'AccessDenied: ux may not delete releases/a.bin' }])));
  assert.deepEqual(end, { type: 'warning', text: '1 object could not be deleted. You do not have permission to do this. Ask an administrator for access.' });
});

test('a delete that went through ends with the count; a running job is followed; a cancel says how far it got', async () => {
  assert.deepEqual(await followDeleteJob(5, 2, api(view({ status: 'running' }), view({ objects_done: 2 }))), { type: 'success', text: '2 objects deleted' });
  assert.deepEqual(await followDeleteJob(5, 4, api(view({ status: 'cancelled', objects_done: 1 }))), { type: 'warning', text: 'Delete stopped. 1 of 4 objects deleted.' });
});

test('a job that never ends in the looks the browser takes ends with no message', async () => {
  assert.equal(await followDeleteJob(5, 2, api(view({ status: 'running' })), { looks: 3 }), null);
});

// R65-1: a status read that the session may no longer make ends the follow at once.
const failing = (status: number) => {
  let reads = 0;
  return {
    reads: () => reads,
    api: {
      get: async (): Promise<BulkJob> => {
        reads++;
        throw new ApiError('refused', status);
      },
      wait: async () => {},
    },
  };
};

for (const status of [401, 403, 404]) {
  test(`a ${status} on the status read stops the follow after one read and says the outcome is unknown`, async () => {
    const f = failing(status);
    const end = await followDeleteJob(5, 700, f.api, { looks: 600 });
    assert.equal(f.reads(), 1);
    assert.deepEqual(end, { type: 'warning', text: 'The outcome of the delete is unknown; the list shows what the server holds' });
  });
}

test('transient read errors are retried a few times, then the outcome is unknown', async () => {
  const f = failing(503);
  const end = await followDeleteJob(5, 700, f.api, { looks: 600 });
  assert.ok(f.reads() > 1 && f.reads() <= 10, `reads: ${f.reads()}`);
  assert.equal(end?.type, 'warning');
});

// R65-3: a gateway error or a lost connection is followed with a backoff for about a minute, not five seconds.
for (const [name, error] of [['a 503', new ApiError('x', 503)], ['no answer', new ApiError('x', 0)]] as const) {
  test(`${name} on the status read is followed for a minute before the outcome is unknown`, async () => {
    vi.useFakeTimers();
    try {
      let reads = 0;
      const timed = {
        get: async (): Promise<BulkJob> => {
          reads++;
          throw error;
        },
        wait: (ms: number) => new Promise<void>((r) => setTimeout(r, ms)),
      };
      let end: Awaited<ReturnType<typeof followDeleteJob>> | undefined;
      void followDeleteJob(5, 700, timed).then((e) => (end = e));
      await vi.advanceTimersByTimeAsync(30_000);
      assert.equal(end, undefined, 'still following after 30 s');
      assert.ok(reads > 2, `reads: ${reads}`);
      await vi.advanceTimersByTimeAsync(45_000);
      assert.deepEqual(end, { type: 'warning', text: 'The outcome of the delete is unknown; the list shows what the server holds' });
    } finally {
      vi.useRealTimers();
    }
  });
}

test('a job that answers again after 40 s of gateway errors is followed to its end', async () => {
  vi.useFakeTimers();
  try {
    let now = 0;
    const timed = {
      get: async (): Promise<BulkJob> => {
        if (now < 40_000) throw new ApiError('x', 502);
        return view({ objects_done: 2 });
      },
      wait: (ms: number) => new Promise<void>((r) => setTimeout(() => ((now += ms), r()), ms)),
    };
    let end: Awaited<ReturnType<typeof followDeleteJob>> | undefined;
    void followDeleteJob(5, 2, timed).then((e) => (end = e));
    await vi.advanceTimersByTimeAsync(60_000);
    assert.deepEqual(end, { type: 'success', text: '2 objects deleted' });
  } finally {
    vi.useRealTimers();
  }
});

test('a transient error between good reads does not end the follow', async () => {
  const seq: Array<BulkJob | Error> = [new ApiError('x', 503), view({ status: 'running' }), new ApiError('x', 503), view({ objects_done: 2 })];
  const api = { get: async () => { const n = seq.shift()!; if (n instanceof Error) throw n; return n; }, wait: async () => {} };
  assert.deepEqual(await followDeleteJob(5, 2, api), { type: 'success', text: '2 objects deleted' });
});
