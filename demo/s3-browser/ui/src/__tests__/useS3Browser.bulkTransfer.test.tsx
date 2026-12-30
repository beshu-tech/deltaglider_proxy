/**
 * Bulk copy and move (cockroach scan 2026-10-10, UI finding H, limits
 * finding 3). They sent the whole selection as ONE request that the proxy
 * ran one item at a time: no progress, no cancel, a front-proxy timeout
 * showed an error while the copy went on, and 50 selected folders were
 * listed in full (up to 500,000 keys) before the server refused anything
 * over 10,000.
 *
 * Now: the folders are listed a few at a time and the listing stops once the
 * selection passes 10,000 objects; ONE server job copies or moves every item
 * and the browser follows it, with progress, Cancel (after the page in
 * flight), errors that say how many objects went before the failure, and a
 * session expiry handed to the sign-in path. The job goes on without the tab.
 */
import { act, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, beforeEach, describe, expect, test, vi } from 'vitest';
import type { BulkTransferOutcome } from '../bulkTransfer';
import { isSessionExpired } from '../errorHandling';
import { json, mockFetch, type RecordedRequest } from '../test/fetchMock';
import { renderHookWithQuery, renderWithQuery } from '../test/render';
import { JOBS_START, jobView, transferJobServer } from '../test/bulkJobs';

const listing = vi.hoisted(() => ({ loads: 0 }));

vi.mock('../s3client', () => ({
  hasCredentials: () => true,
  listDirectKeys: async () => ({ keys: [], truncated: false }),
  getBucket: () => 'releases',
  setBucket: () => {},
  headObject: async () => ({ storageType: 'passthrough', storedSize: 1 }),
  listBuckets: async () => [{ name: 'releases' }, { name: 'archive' }],
  listObjects: async () => {
    listing.loads++;
    return { objects: [], folders: ['builds/nightly/'], isTruncated: false };
  },
}));

// No pause between two reads of the job: each read waits for the test.
vi.mock('../browser/transferJobs', async (orig) => {
  const real = await orig<typeof import('../browser/transferJobs')>();
  return { ...real, transferJobs: { ...real.transferJobs, wait: async () => {} } };
});

import useS3Browser from '../useS3Browser';
import BulkActionBar from '../components/BulkActionBar';
import { folderRowKey } from '../rowKey';

const LIST = '/_/api/admin/objects/list';
const BUCKET_STATUS = '/_/api/admin/jobs/bucket/releases';
const BIG = Array.from({ length: 1201 }, (_, i) => `builds/nightly/${String(i).padStart(4, '0')}.zip`);

let http: ReturnType<typeof mockFetch>;
beforeEach(() => {
  listing.loads = 0;
  http = mockFetch();
  http.on('GET', LIST, json({ keys: BIG, truncated: false }));
  http.on('GET', BUCKET_STATUS, json({ active: null, writes_blocked: false, bulk: [] }));
});
afterEach(() => {
  vi.unstubAllGlobals();
});

async function mountBrowser() {
  const view = renderHookWithQuery(() =>
    useS3Browser({ bucket: 'releases', prefix: 'builds/', q: '', object: '', navigateUrl: () => {} }),
  );
  await waitFor(() => expect(view.result.current.loading).toBe(false));
  return view;
}

type Browser = { current: ReturnType<typeof useS3Browser> };

function start(result: Browser, op: 'copy' | 'move', destPrefix = 'old/') {
  act(() => result.current.toggleKey(folderRowKey('builds/nightly/')));
  let run!: Promise<BulkTransferOutcome>;
  act(() => {
    run = op === 'copy' ? result.current.bulkCopy('archive', destPrefix) : result.current.bulkMove('archive', destPrefix);
  });
  run.catch(() => {}); // the test awaits it; keep an early rejection from counting as unhandled
  return run;
}

const past = { copy: 'copied', move: 'moved' } as const;

const view = (op: 'copy' | 'move', over: Parameters<typeof jobView>[1]) =>
  jobView(op, op === 'move' ? { objects_deleted: over?.objects_done, ...over } : over);

describe.each(['copy', 'move'] as const)('bulk %s', (op) => {
  test('starts ONE job of every item, follows its progress, then clears the selection', async () => {
    const jobs = transferJobServer(http);
    const { result } = await mountBrowser();
    const run = start(result, op);
    await waitFor(() => expect(jobs.reads).toHaveLength(1));
    expect(jobs.starts).toHaveLength(1);
    expect(jobs.starts[0].kind).toBe(op);
    expect(jobs.starts[0].params.items).toHaveLength(1201);
    expect(jobs.starts[0].params.items[0]).toEqual({ source_key: BIG[0], relative: `nightly/${BIG[0].split('/').pop()}` });
    expect(jobs.starts[0].params.no_overwrite).toBe(true);
    expect(result.current.bulkProgress).toMatchObject({ action: op, phase: 'sending', done: 0, total: 1201, stopping: false });

    jobs.answer(view(op, { objects_done: 500 }));
    await waitFor(() => expect(result.current.bulkProgress).toMatchObject({ done: 500, total: 1201 }));
    await waitFor(() => expect(jobs.reads).toHaveLength(2));
    jobs.answer(view(op, { status: 'completed', objects_done: 1201 }));

    await expect(run).resolves.toEqual({
      action: op,
      total: 1201,
      succeeded: 1201,
      failed: 0,
      deleted: op === 'move' ? 1201 : 0,
      failures: [],
      cancelled: false,
    });
    await waitFor(() => expect(result.current.bulkRunning).toBe(false));
    expect(result.current.bulkProgress).toBeNull();
    expect(result.current.selectedKeys.size).toBe(0);
  });

  test('cancel asks the server once, follows the job until it stops, and keeps the selection', async () => {
    const jobs = transferJobServer(http);
    const { result } = await mountBrowser();
    const run = start(result, op);
    await waitFor(() => expect(jobs.reads).toHaveLength(1));
    act(() => result.current.cancelBulk());
    expect(result.current.bulkProgress).toMatchObject({ action: op, phase: 'sending', stopping: true });
    jobs.answer(view(op, { objects_done: 500 }));
    await waitFor(() => expect(jobs.reads).toHaveLength(2));
    expect(jobs.cancels()).toBe(1);
    jobs.answer(view(op, { status: 'cancelled', objects_done: 500 }));
    await expect(run).resolves.toMatchObject({ total: 1201, succeeded: 500, cancelled: true });
    expect(jobs.cancels()).toBe(1);
    await waitFor(() => expect(result.current.bulkRunning).toBe(false));
    expect([...result.current.selectedKeys]).toEqual([folderRowKey('builds/nightly/')]);
  });

  test('a failure mid-run says how many objects went before it', async () => {
    const jobs = transferJobServer(http);
    const { result } = await mountBrowser();
    const run = start(result, op);
    await waitFor(() => expect(jobs.reads).toHaveLength(1));
    jobs.answer(view(op, { objects_done: 500 }));
    await waitFor(() => expect(jobs.reads).toHaveLength(2));
    jobs.answer(json({ error: 'disk full' }, 500));
    // The plain sentence of the cause, without the status code (plainError).
    await expect(run).rejects.toThrow(`Disk full. 500 of 1,201 objects were ${past[op]} before the failure.`);
    await waitFor(() => expect(result.current.bulkRunning).toBe(false));
    expect(result.current.selectedKeys.size).toBe(1);
  });

  test('an expired session rejects with the session error itself (sign-in path)', async () => {
    transferJobServer(http, () => json({ error: 'unauthorized' }, 401));
    const { result } = await mountBrowser();
    const run = start(result, op);
    const err = await run.then(
      () => null,
      (e: unknown) => e,
    );
    expect(isSessionExpired(err)).toBe(true);
    await waitFor(() => expect(result.current.bulkRunning).toBe(false));
  });

  test('leaving the page asks first only before the job starts: the job goes on without the tab', async () => {
    const jobs = transferJobServer(http);
    let listed!: () => void;
    http.on('GET', LIST, (_req: RecordedRequest) => () =>
      new Promise<Response>((resolve) => {
        listed = () => resolve(json({ keys: BIG, truncated: false }));
      }),
    );
    const { result } = await mountBrowser();
    const leave = () => {
      const ev = new Event('beforeunload', { cancelable: true });
      window.dispatchEvent(ev);
      return ev.defaultPrevented;
    };
    expect(leave()).toBe(false);
    const run = start(result, op);
    await waitFor(() => expect(listed).toBeTypeOf('function'));
    expect(leave()).toBe(true);
    listed();
    await waitFor(() => expect(jobs.reads).toHaveLength(1));
    expect(leave()).toBe(false);
    jobs.answer(view(op, { status: 'completed', objects_done: 1201 }));
    await run;
  });

  test('a selection over 10,000 objects stops listing more folders and starts no job', async () => {
    const folders = Array.from({ length: 30 }, (_, i) => `builds/f${String(i).padStart(2, '0')}/`);
    http.on('GET', LIST, (req: RecordedRequest) => {
      const prefix = new URLSearchParams(req.path.split('?')[1]).get('prefix') ?? '';
      return json({ keys: Array.from({ length: 400 }, (_, i) => `${prefix}${i}.zip`), truncated: false });
    });
    transferJobServer(http);
    const { result } = await mountBrowser();
    for (const f of folders) act(() => result.current.toggleKey(folderRowKey(f)));
    await act(async () => {
      await expect(
        op === 'copy' ? result.current.bulkCopy('archive', 'old/') : result.current.bulkMove('archive', 'old/'),
      ).rejects.toThrow(/more than 10,000 objects.*Nothing was (copied|moved)\.$/);
    });
    // 26 folders hold 10,400 objects; the four requests in flight may finish, no more start.
    expect(http.callsTo('GET', LIST).length).toBeLessThanOrEqual(26 + 3);
    expect(http.callsTo('POST', JOBS_START)).toHaveLength(0);
  });

  test('a destination that is another selected object is refused before the job starts', async () => {
    // Same bucket; the folder's own subfolder is the destination, and one of
    // its keys is where another selected object lands.
    http.on('GET', LIST, json({ keys: [...BIG, 'builds/nightly/x/nightly/0000.zip'], truncated: false }));
    transferJobServer(http);
    const { result } = await mountBrowser();
    act(() => result.current.toggleKey(folderRowKey('builds/nightly/')));
    await act(async () => {
      const run = op === 'copy' ? result.current.bulkCopy('releases', 'builds/nightly/x/') : result.current.bulkMove('releases', 'builds/nightly/x/');
      await expect(run).rejects.toThrow(/builds\/nightly\/x\/nightly\/0000\.zip/);
    });
    expect(http.callsTo('POST', JOBS_START)).toHaveLength(0);
  });
});

// The same cap guards the ZIP, which used to list every folder first and
// then refuse the selection over 10,000 files.
test('a ZIP of more than 10,000 objects stops listing more folders', async () => {
  http.on('GET', LIST, (req: RecordedRequest) => {
    const prefix = new URLSearchParams(req.path.split('?')[1]).get('prefix') ?? '';
    return json({ keys: Array.from({ length: 400 }, (_, i) => `${prefix}${i}.zip`), truncated: false });
  });
  const { result } = await mountBrowser();
  for (let i = 0; i < 30; i++) act(() => result.current.toggleKey(folderRowKey(`builds/f${String(i).padStart(2, '0')}/`)));
  await act(async () => {
    await expect(result.current.downloadZip()).rejects.toThrow(/more than 10,000 objects/);
  });
  expect(http.callsTo('GET', LIST).length).toBeLessThanOrEqual(26 + 3);
});

test('a move reloads the listing when a page of the job ends, not on every read', async () => {
  const jobs = transferJobServer(http);
  const { result } = await mountBrowser();
  start(result, 'move');
  await waitFor(() => expect(jobs.reads).toHaveLength(1));
  const loads = listing.loads;
  jobs.answer(view('move', { objects_done: 500 }));
  await waitFor(() => expect(jobs.reads).toHaveLength(2));
  await waitFor(() => expect(listing.loads).toBe(loads + 1));
  jobs.answer(view('move', { objects_done: 500 }));
  await waitFor(() => expect(jobs.reads).toHaveLength(3));
  expect(listing.loads).toBe(loads + 1);
  act(() => result.current.cancelBulk());
  jobs.answer(view('move', { status: 'cancelled', objects_done: 500 }));
  await waitFor(() => expect(result.current.bulkRunning).toBe(false));
});

test('wired to the action bar: the copy closes the picker, shows its progress, and Cancel stops it', async () => {
  const jobs = transferJobServer(http);
  function Harness() {
    const s3 = useS3Browser({ bucket: 'releases', prefix: 'builds/', q: '', object: '', navigateUrl: () => {} });
    return (
      <>
        <button onClick={() => s3.toggleKey(folderRowKey('builds/nightly/'))}>pick</button>
        {(s3.selectedKeys.size > 0 || s3.bulkRunning) && (
          <BulkActionBar includeOrigins
            selectedCount={s3.selectedKeys.size}
            onCopy={s3.bulkCopy}
            progress={s3.bulkProgress}
            onCancel={s3.cancelBulk}
            currentPrefix={s3.prefix}
            selectionKeys={s3.selectedKeys}
          />
        )}
      </>
    );
  }
  const user = userEvent.setup();
  renderWithQuery(<Harness />);
  await user.click(await screen.findByRole('button', { name: 'pick' }));
  await user.click(screen.getByRole('button', { name: 'Copy 1 selected object' }));
  const dialog = await screen.findByRole('dialog');
  const path = within(dialog).getByPlaceholderText('/ (bucket root)');
  await user.clear(path);
  await user.type(path, 'old');
  await user.click(within(dialog).getByRole('button', { name: 'Copy 1 folder' }));

  const toolbar = screen.getByRole('toolbar', { name: 'Selection actions' });
  await waitFor(() => expect(jobs.reads).toHaveLength(1));
  await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
  await waitFor(() => expect(within(toolbar).getByRole('status')).toHaveTextContent('Copying 0 of 1,201 · 0%…'));
  expect(within(toolbar).getByRole('progressbar', { name: 'Bulk copy progress' })).toBeInTheDocument();

  jobs.answer(view('copy', { objects_done: 500 }));
  await waitFor(() => expect(within(toolbar).getByRole('status')).toHaveTextContent('Copying 500 of 1,201 · 41%'));
  await waitFor(() => expect(jobs.reads).toHaveLength(2));
  await user.click(within(toolbar).getByRole('button', { name: 'Cancel copy' }));
  expect(within(toolbar).getByRole('status')).toHaveTextContent('Stopping after this page…');
  jobs.answer(view('copy', { objects_done: 1000 }));
  await waitFor(() => expect(jobs.reads).toHaveLength(3));
  jobs.answer(view('copy', { status: 'cancelled', objects_done: 1000 }));
  expect(await screen.findByText('Copy stopped. 1,000 of 1,201 objects copied.')).toBeInTheDocument();
  expect(http.callsTo('POST', JOBS_START)).toHaveLength(1);
  expect(jobs.cancels()).toBe(1);
});
