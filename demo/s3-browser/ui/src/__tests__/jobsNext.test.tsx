import { Profiler } from 'react';
import type { QueryClient } from '@tanstack/react-query';
import { act, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { RouterProvider } from 'react-aria-components';
import { afterEach, beforeEach, describe, expect, test, vi } from 'vitest';
import type { RunEntry } from '../adminApi';
import { ToastProvider } from '../kit/Toast';
import { JobsList } from '../next/JobsPage';
import { STOP_ANSWER_MS } from '../next/jobStop';
import { json, mockFetch } from '../test/fetchMock';
import { renderWithQuery } from '../test/render';

const RUNS = '/_/api/admin/jobs/runs';
let http: ReturnType<typeof mockFetch>;
let listed: RunEntry[];
let client: QueryClient;
let renders = 0;

const oneOff = (over: Partial<RunEntry> = {}): RunEntry => ({
  id: 'maintenance:7',
  job_id: 'maintenance:7',
  kind: 'delete',
  name: 'releases',
  scope: { bucket: 'releases' },
  trigger: 'oneoff',
  status: 'running',
  progress: { processed: 1200, total: 5000, bytes: 0, failed: 0, skipped: 0 },
  origin: 'file-browser',
  started_by: 'dana',
  started_at: 1_700_000_000,
  detail: { prefixes: ['old/'], objects: 0 },
  ...over,
});
const ruleRun = (over: Partial<RunEntry> = {}): RunEntry =>
  oneOff({ id: 'replication:nightly#4', job_id: 'replication:nightly', run_id: 4, kind: 'replication', name: 'nightly', origin: 'schedule', started_by: undefined, trigger: 'continuous', detail: {}, ...over });
beforeEach(() => {
  listed = [oneOff()];
  http = mockFetch();
  http.on('GET', RUNS, () => json({ runs: listed }));
  http.on('GET', '/_/api/admin/buckets', json({ buckets: [{ name: 'releases' }] }));
  renders = 0;
});

const view = (search = '', navigate = vi.fn()) => {
  ({ client } = renderWithQuery(
    <Profiler id="jobs" onRender={() => (renders += 1)}>
      <RouterProvider navigate={vi.fn()}>
        <ToastProvider>
          <JobsList search={search} navigate={navigate} onSessionExpired={vi.fn()} />
        </ToastProvider>
      </RouterProvider>
    </Profiler>,
  ));
  return navigate;
};

test('the list shows each run with its status and counts; a run opens its detail', async () => {
  listed = [oneOff(), oneOff({ id: 'maintenance:6', job_id: 'maintenance:6', status: 'completed', progress: { processed: 10, bytes: 0, failed: 2, skipped: 1 } })];
  const navigate = view();
  const rows = await screen.findAllByRole('button', { name: /Delete · old\// });
  expect(rows[0]).toHaveTextContent('Running · 1,200 of 5,000 objects so far');
  expect(rows[1]).toHaveTextContent('Completed, 2 failed · 10 deleted, 1 kept because they changed after the request');
  await userEvent.setup().click(rows[0]);
  expect(navigate).toHaveBeenCalledWith('/_/admin/jobs?ui=next&job=maintenance%3A7', { replace: false });
});

test('no run at all says "No runs"; a filter that matches nothing says so', async () => {
  listed = [];
  view();
  expect(await screen.findByText('No runs')).toBeInTheDocument();
});

test('a filter goes to the server as a query, and the rule filter can be cleared', async () => {
  listed = [];
  const navigate = view('?status=failed&rule=replication%3Anightly');
  expect(await screen.findByText('No runs match these filters')).toBeInTheDocument();
  expect(http.callsTo('GET', RUNS)[0].path).toBe('/_/api/admin/jobs/runs?status=failed&rule=replication%3Anightly');
  expect(screen.getByText('Replication rule nightly')).toBeInTheDocument();
  await userEvent.setup().click(screen.getByRole('button', { name: 'Show Every Rule' }));
  expect(navigate).toHaveBeenCalledWith('/_/admin/jobs?ui=next&status=failed', { replace: true });
});

test('Stop of a running delete names the page rule; the line follows the server, then the read', async () => {
  http.on('POST', '/_/api/admin/jobs/maintenance%3A7/cancel', json({ status: 'cancelling' }));
  const user = userEvent.setup();
  view('?job=maintenance%3A7');
  await user.click(await screen.findByRole('button', { name: 'Stop Job…' }));
  const dialog = await screen.findByRole('alertdialog');
  expect(dialog).toHaveTextContent(
    'The job stops after its current page of up to 1,000 objects. Objects it deleted stay deleted. As last read, it deleted 1,200 objects',
  );
  await user.click(within(dialog).getByRole('button', { name: 'Stop Job' }));
  expect(await screen.findByText('The proxy is stopping the job')).toBeInTheDocument();
  expect(http.callsTo('POST', '/_/api/admin/jobs/maintenance%3A7/cancel')).toHaveLength(1);
  listed = [oneOff({ status: 'cancelled', progress: { processed: 2000, total: 5000, bytes: 0, failed: 0, skipped: 0 } })];
  await user.click(screen.getByRole('button', { name: 'Check Again' }));
  expect(await screen.findByText('The job ended: Stopped')).toBeInTheDocument();
});

test('a stop with no answer says the outcome is unknown and offers Retry; it never claims an end', async () => {
  http.on('POST', '/_/api/admin/jobs/maintenance%3A7/cancel', () => {
    throw new TypeError('Failed to fetch');
  });
  const user = userEvent.setup();
  view('?job=maintenance%3A7');
  await user.click(await screen.findByRole('button', { name: 'Stop Job…' }));
  await user.click(within(await screen.findByRole('alertdialog')).getByRole('button', { name: 'Stop Job' }));
  expect(await screen.findByText(/not known whether the stop arrived/)).toBeInTheDocument();
  await user.click(screen.getByRole('button', { name: 'Check Again' }));
  await waitFor(() => expect(http.callsTo('GET', RUNS).length).toBeGreaterThan(1));
  expect(screen.getByText(/not known whether the stop arrived/)).toBeInTheDocument();
  expect(screen.getByRole('button', { name: 'Retry Stop' })).toBeInTheDocument();
});

test('a waiting delayed delete shows its time; a stop cancels it at once', async () => {
  const at = Math.floor(Date.now() / 1000) + 45;
  listed = [oneOff({ status: 'queued', not_before: at, started_at: null, created_at: at - 10, progress: { processed: 0, bytes: 0, failed: 0, skipped: 0 } })];
  http.on('POST', '/_/api/admin/jobs/maintenance%3A7/cancel', json({ status: 'cancelled' }));
  const user = userEvent.setup();
  view('?job=maintenance%3A7');
  expect(await screen.findByText(/^Does not start before /)).toBeInTheDocument();
  await user.click(screen.getByRole('button', { name: 'Stop Job…' }));
  const dialog = await screen.findByRole('alertdialog');
  expect(dialog).toHaveTextContent(/The job waits: it does not start before .*A stop that arrives while it waits ends it, and the job changes no further object/);
  await user.click(within(dialog).getByRole('button', { name: 'Stop Job' }));
  expect(await screen.findByText('Stopped. The job was waiting, so it ended before it changed any further object')).toBeInTheDocument();
  // The next read shows the job cancelled: the line keeps what the server said.
  listed = [oneOff({ status: 'cancelled', progress: { processed: 0, bytes: 0, failed: 0, skipped: 0 } })];
  const reads = http.callsTo('GET', RUNS).length;
  await user.click(screen.getByRole('button', { name: 'Check Again' }));
  await waitFor(() => expect(http.callsTo('GET', RUNS).length).toBeGreaterThan(reads));
  expect(await screen.findByText('Stopped', { selector: '.kit-status > span' })).toBeInTheDocument();
  expect(screen.getByText('Stopped. The job was waiting, so it ended before it changed any further object')).toBeInTheDocument();
});

test('a failed object shows in the detail with its error', async () => {
  listed = [oneOff({ kind: 'copy', status: 'completed', progress: { processed: 1, bytes: 0, failed: 1, skipped: 0 }, detail: { dest_bucket: 'db-archive', dest_prefix: '', objects: 2 } })];
  http.on('GET', '/_/api/admin/jobs/maintenance%3A7/failures', json({ failures: [{ id: 1, occurred_at: 1_700_000_000, bucket: 'releases', object_key: 'gone.zip', error: 'NoSuchKey: the source object does not exist' }], total: 1 }));
  view('?job=maintenance%3A7');
  const failures = await screen.findByRole('heading', { name: 'Failures' });
  expect(failures).toBeInTheDocument();
  expect(await screen.findByText('releases/gone.zip')).toBeInTheDocument();
  expect(screen.getByText('NoSuchKey: the source object does not exist.')).toBeInTheDocument();
});

test('Remove From List deletes the record and goes back to the list', async () => {
  listed = [oneOff({ status: 'completed' })];
  http.on('POST', '/_/api/admin/jobs/maintenance%3A7/delete', () => new Response(null, { status: 204 }));
  const user = userEvent.setup();
  const navigate = view('?job=maintenance%3A7');
  await user.click(await screen.findByRole('button', { name: 'Remove From List…' }));
  const dialog = await screen.findByRole('alertdialog');
  expect(dialog).toHaveTextContent('It changes no object');
  await user.click(within(dialog).getByRole('button', { name: 'Remove From List' }));
  await waitFor(() => expect(navigate).toHaveBeenCalledWith('/_/admin/jobs?ui=next', { replace: true }));
});

test('a run that no read finds is "no longer listed", never completed', async () => {
  listed = [];
  http.on('GET', '/_/api/admin/jobs/maintenance%3A9', json({ error: 'not found' }, 404));
  view('?job=maintenance%3A9');
  expect(await screen.findByRole('heading', { name: 'This Job Is No Longer Listed' })).toBeInTheDocument();
  expect(screen.queryByText(/Completed/)).toBeNull();
});

test('an old link to a rule opens that rule on its page', async () => {
  const navigate = view('?job=replication%3Anightly');
  await waitFor(() => expect(navigate).toHaveBeenCalledWith('/_/admin/storage/replication?ui=next&rule=nightly', { replace: true }));
});

/** A settled page renders no more while 30 tasks run; a render loop renders in each (no clock: a count of tasks). */
const settled = async () => {
  const before = renders;
  for (let i = 0; i < 30; i += 1) await new Promise<void>((done) => setTimeout(done, 0));
  expect(renders - before).toBeLessThan(5);
};
/** A clock that moves on every read, as in a browser where a render takes a millisecond or more. */
const movingClock = () => {
  let t = 1_700_000_000_000;
  vi.spyOn(Date, 'now').mockImplementation(() => (t += 1));
};

test('a one-off that the list does not hold is read on its own, with no render loop', async () => {
  listed = [];
  movingClock();
  const errors = vi.spyOn(console, 'error');
  http.on('GET', '/_/api/admin/jobs/maintenance%3A9', json(oneOff({ id: 'maintenance:9', job_id: 'maintenance:9', status: 'completed' })));
  view('?job=maintenance%3A9');
  const h1 = await screen.findByRole('heading', { level: 1, name: /Delete · / });
  await settled();
  expect(errors.mock.calls.flat().join(' ')).not.toMatch(/Maximum update depth/);
  // The detail mounted while it loaded: the heading gets focus once the run shows.
  expect(h1).toHaveFocus();
});

test('a rule run that the list does not hold is read by its id, with no render loop', async () => {
  listed = [];
  movingClock();
  http.on('GET', '/_/api/admin/jobs/replication%3Anightly%234', json(ruleRun({ status: 'completed' })));
  view('?job=replication%3Anightly%234');
  expect(await screen.findByRole('heading', { level: 1, name: /Replication · / })).toBeInTheDocument();
  await settled();
});

test('a rule run that the proxy no longer keeps is "no longer listed"', async () => {
  listed = [];
  http.on('GET', '/_/api/admin/jobs/replication%3Anightly%2312', json({ error: 'not found' }, 404));
  view('?job=replication%3Anightly%2312');
  expect(await screen.findByRole('heading', { name: 'This Run Is No Longer Listed' })).toBeInTheDocument();
});

const KILL = '/_/api/admin/jobs/replication%3Anightly/kill';
const stopRun = async () => {
  const user = userEvent.setup();
  view('?job=replication%3Anightly%234');
  await user.click(await screen.findByRole('button', { name: 'Stop Run…' }));
  await user.click(within(await screen.findByRole('alertdialog')).getByRole('button', { name: 'Stop Run' }));
  return user;
};

test('Stop Run names its run, with no read before it', async () => {
  listed = [ruleRun()];
  http.on('POST', KILL, json({ killing: true, run_id: 4 }, 202));
  const user = await stopRun();
  expect(await screen.findByText('The proxy is stopping the run')).toBeInTheDocument();
  expect(http.callsTo('POST', KILL).map((c) => c.path)).toEqual([`${KILL}?run_id=4`]);
  expect(http.calls.filter((c) => c.path.includes('/runs?limit'))).toHaveLength(0);
  listed = [ruleRun({ status: 'completed' })];
  await user.click(screen.getByRole('button', { name: 'Check Again' }));
  expect(await screen.findByText('The run ended: Completed. The stop reached it, but it came to its end before the stop took effect')).toBeInTheDocument();
});

test('Stop Run of a run already stopping follows that stop, and ends when the run ends', async () => {
  listed = [ruleRun()];
  http.on('POST', KILL, () => {
    listed = [ruleRun({ status: 'cancelling' })];
    return json({ error: 'The run already ended, so nothing was stopped.' }, 409);
  });
  const user = await stopRun();
  expect(await screen.findByText('The proxy is stopping the run')).toBeInTheDocument();
  listed = [ruleRun({ status: 'cancelled' })];
  await user.click(screen.getByRole('button', { name: 'Check Again' }));
  expect(await screen.findByText('The run ended: Stopped')).toBeInTheDocument();
});

test('a replication run with skipped objects shows no Failures group and reads no failures', async () => {
  listed = [ruleRun({ status: 'completed', progress: { processed: 2, bytes: 0, failed: 0, skipped: 3 } })];
  view('?job=replication%3Anightly%234');
  expect(await screen.findByRole('heading', { level: 1 })).toBeInTheDocument();
  await settled();
  expect(screen.queryByRole('heading', { name: 'Failures' })).toBeNull();
  expect(http.calls.filter((c) => c.path.includes('/failures'))).toHaveLength(0);
});

test('the stop line is a live region that is there before the first message', async () => {
  http.on('POST', '/_/api/admin/jobs/maintenance%3A7/cancel', json({ status: 'cancelling' }));
  const user = userEvent.setup();
  view('?job=maintenance%3A7');
  const stop = await screen.findByRole('button', { name: 'Stop Job…' });
  const region = screen.getByRole('status', { name: 'Stop Progress' });
  expect(region).toBeEmptyDOMElement();
  await user.click(stop);
  await user.click(within(await screen.findByRole('alertdialog')).getByRole('button', { name: 'Stop Job' }));
  await waitFor(() => expect(region).toHaveTextContent('The proxy is stopping the job'));
  expect(screen.getByRole('status', { name: 'Stop Progress' })).toBe(region);
});

test('after a stop the Stop row goes away and focus moves to the heading, not to the page body', async () => {
  const at = Math.floor(Date.now() / 1000) + 45;
  listed = [oneOff({ status: 'queued', not_before: at, started_at: null, created_at: at - 10, progress: { processed: 0, bytes: 0, failed: 0, skipped: 0 } })];
  http.on('POST', '/_/api/admin/jobs/maintenance%3A7/cancel', () => {
    listed = [oneOff({ status: 'cancelled', progress: { processed: 0, bytes: 0, failed: 0, skipped: 0 } })];
    return json({ status: 'cancelled' });
  });
  const user = userEvent.setup();
  view('?job=maintenance%3A7');
  await user.click(await screen.findByRole('button', { name: 'Stop Job…' }));
  await user.click(within(await screen.findByRole('alertdialog')).getByRole('button', { name: 'Stop Job' }));
  await waitFor(() => expect(screen.queryByRole('button', { name: 'Stop Job…' })).toBeNull());
  await waitFor(() => expect(screen.getByRole('heading', { level: 1 })).toHaveFocus());
});

test('the Stop dialog closes when the run ends while it is open', async () => {
  const user = userEvent.setup();
  view('?job=maintenance%3A7');
  await user.click(await screen.findByRole('button', { name: 'Stop Job…' }));
  expect(await screen.findByRole('alertdialog')).toBeInTheDocument();
  listed = [oneOff({ status: 'completed' })];
  await client.invalidateQueries();
  await waitFor(() => expect(screen.queryByRole('alertdialog')).toBeNull());
  await waitFor(() => expect(screen.getByRole('heading', { level: 1 })).toHaveFocus());
});

test('a waiting job with no start time says that it waits to start', async () => {
  listed = [oneOff({ status: 'queued', started_at: null, progress: { processed: 0, bytes: 0, failed: 0, skipped: 0 } })];
  const user = userEvent.setup();
  view('?job=maintenance%3A7');
  await user.click(await screen.findByRole('button', { name: 'Stop Job…' }));
  const dialog = await screen.findByRole('alertdialog');
  expect(dialog).toHaveTextContent(/The job waits to start/);
});

/** A request that answers only when the test says so. */
const later = () => {
  let answer: (r: Response) => void = () => undefined;
  const reply = new Promise<Response>((done) => {
    answer = done;
  });
  return { reply: () => reply, answer: (r: Response) => answer(r) };
};

describe('a stop with no answer never traps the page', () => {
  beforeEach(() => {
    vi.useFakeTimers({ shouldAdvanceTime: true });
  });
  afterEach(() => {
    vi.useRealTimers();
  });

  test('a cancel that never answers ends at the deadline: the dialog closes and Retry Stop shows', async () => {
    http.on('POST', '/_/api/admin/jobs/maintenance%3A7/cancel', () => new Promise<Response>(() => undefined));
    const user = userEvent.setup({ advanceTimers: vi.advanceTimersByTime });
    view('?job=maintenance%3A7');
    await user.click(await screen.findByRole('button', { name: 'Stop Job…' }));
    await user.click(within(await screen.findByRole('alertdialog')).getByRole('button', { name: 'Stop Job' }));
    expect(await screen.findByText('Sending the stop…')).toBeInTheDocument();
    await act(() => vi.advanceTimersByTimeAsync(STOP_ANSWER_MS));
    await waitFor(() => expect(screen.queryByRole('alertdialog')).toBeNull());
    expect(screen.getByRole('button', { name: 'Retry Stop' })).toBeInTheDocument();
    expect(screen.getByText(/not known whether the stop arrived/)).toBeInTheDocument();
  });
});

test('Retry Stop goes away under its own focus while it sends: focus goes to the heading', async () => {
  let tries = 0;
  const second = later();
  http.on('POST', '/_/api/admin/jobs/maintenance%3A7/cancel', () => {
    tries += 1;
    if (tries === 1) throw new TypeError('Failed to fetch');
    return second.reply();
  });
  const user = userEvent.setup();
  view('?job=maintenance%3A7');
  await user.click(await screen.findByRole('button', { name: 'Stop Job…' }));
  await user.click(within(await screen.findByRole('alertdialog')).getByRole('button', { name: 'Stop Job' }));
  await user.click(await screen.findByRole('button', { name: 'Retry Stop' }));
  await waitFor(() => expect(screen.queryByRole('button', { name: 'Retry Stop' })).toBeNull());
  expect(screen.getByRole('heading', { level: 1 })).toHaveFocus();
  second.answer(json({ status: 'cancelling' }));
  expect(await screen.findByText('The proxy is stopping the job')).toBeInTheDocument();
});

test('the heading does not take focus that the user moved elsewhere while the run loaded', async () => {
  listed = [];
  const read = later();
  http.on('GET', '/_/api/admin/jobs/maintenance%3A9', () => read.reply());
  const elsewhere = document.body.appendChild(document.createElement('button'));
  try {
    view('?job=maintenance%3A9');
    await waitFor(() => expect(http.callsTo('GET', '/_/api/admin/jobs/maintenance%3A9')).toHaveLength(1));
    elsewhere.focus();
    read.answer(json(oneOff({ id: 'maintenance:9', job_id: 'maintenance:9', status: 'completed' })));
    expect(await screen.findByRole('heading', { level: 1, name: /Delete · / })).toBeInTheDocument();
    expect(elsewhere).toHaveFocus();
  } finally {
    elsewhere.remove();
  }
});

test('a run that drops out of the filtered list stays on screen while its own read loads', async () => {
  const read = later();
  http.on('GET', '/_/api/admin/jobs/maintenance%3A7', () => read.reply());
  view('?status=active&job=maintenance%3A7');
  const h1 = await screen.findByRole('heading', { level: 1, name: /Delete · / });
  expect(h1).toHaveFocus();
  listed = [];
  await client.invalidateQueries({ queryKey: ['jobs'] });
  await waitFor(() => expect(http.callsTo('GET', '/_/api/admin/jobs/maintenance%3A7')).toHaveLength(1));
  expect(screen.queryByText('Loading the job')).toBeNull();
  expect(screen.getByRole('heading', { level: 1, name: /Delete · / })).toBe(h1);
  expect(h1).toHaveFocus();
  read.answer(json(oneOff({ status: 'completed' })));
  expect(await screen.findByText('Completed')).toBeInTheDocument();
});

describe('Start a Job', () => {
  test('Heal Metadata and Re-Encrypt Buckets open their dialogs here, and no link leaves the interface', async () => {
    const user = userEvent.setup();
    view();
    const group = (await screen.findByRole('heading', { level: 2, name: 'Start a Job' })).closest('section')!;
    expect(within(group).queryAllByRole('link').every((a) => !a.getAttribute('href')?.includes('ui=classic'))).toBe(true);
    await user.click(within(group).getByRole('button', { name: 'Heal Metadata…' }));
    expect(await screen.findByRole('dialog', { name: 'Heal Metadata' })).toBeInTheDocument();
    await user.click(screen.getByRole('button', { name: 'Cancel' }));
    await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
    await user.click(within(group).getByRole('button', { name: 'Re-Encrypt Buckets…' }));
    expect(await screen.findByRole('dialog', { name: 'Re-Encrypt Buckets' })).toBeInTheDocument();
  });
});

test('R20-3: a job queued behind another job names it, in the list and in the detail, and counts no objects', async () => {
  listed = [
    oneOff({
      id: 'maintenance:8',
      job_id: 'maintenance:8',
      kind: 'migrate',
      name: 'releases',
      status: 'queued',
      started_at: null,
      created_at: 1_700_000_000,
      progress: { processed: 0, bytes: 0, failed: 0, skipped: 0 },
      waiting_for: { id: 'maintenance:3', kind: 'reencrypt' },
      detail: { target_backend: 'hetzner' },
    }),
  ];
  view();
  const row = await screen.findByRole('button', { name: /Migrate/ });
  expect(row).toHaveTextContent('Waiting to start · Waiting for job #3 (re-encrypt) to finish.');
  expect(row).not.toHaveTextContent(/so far|No object counted/);
});

test('R20-3: the detail of a queued job says why it waits, and its Objects line says it has not started', async () => {
  listed = [
    oneOff({
      status: 'queued',
      kind: 'backfill-metadata',
      started_at: null,
      created_at: 1_700_000_000,
      progress: { processed: 0, bytes: 0, failed: 0, skipped: 0 },
      waiting_for: { id: 'maintenance:3', kind: 'reencrypt' },
    }),
  ];
  view('?job=maintenance%3A7');
  expect(await screen.findByText('Waiting for job #3 (re-encrypt) to finish.')).toBeInTheDocument();
  expect(screen.getByText('Not started')).toBeInTheDocument();
  expect(screen.queryByText(/so far|No object counted/)).toBeNull();
});
