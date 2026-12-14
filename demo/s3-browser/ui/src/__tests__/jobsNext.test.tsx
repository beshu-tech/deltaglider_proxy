import { Profiler } from 'react';
import type { QueryClient } from '@tanstack/react-query';
import { act, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { RouterProvider } from 'react-aria-components';
import { afterEach, beforeEach, describe, expect, test, vi } from 'vitest';
import type { JobRunEntry, RunEntry } from '../adminApi';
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
const entry = (id: number, status: JobRunEntry['status']): JobRunEntry => ({
  id,
  status,
  triggered_by: 'scheduler',
  started_at: 1,
  objects_scanned: 0,
  objects_processed: 0,
  objects_skipped: 0,
  bytes: 0,
  errors: 0,
});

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
  expect(rows[1]).toHaveTextContent('Completed, 2 failed · 10 deleted, 1 kept because they changed after the request, 2 failed');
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
  listed = [oneOff({ status: 'queued', started_at: null, created_at: at - 10, progress: { processed: 0, bytes: 0, failed: 0, skipped: 0 } })];
  http.on('GET', '/_/api/admin/objects/jobs/7', json({ job: { id: 7, kind: 'delete', status: 'queued', not_before: at }, failures: [] }));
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

test('Stop Run checks that this run is the newest running one before it sends the kill', async () => {
  listed = [ruleRun()];
  http.on('GET', '/_/api/admin/jobs/replication%3Anightly/runs', json({ runs: [entry(5, 'running'), entry(4, 'completed')] }));
  const user = userEvent.setup();
  view('?job=replication%3Anightly%234');
  await user.click(await screen.findByRole('button', { name: 'Stop Run…' }));
  await user.click(within(await screen.findByRole('alertdialog')).getByRole('button', { name: 'Stop Run' }));
  expect(await screen.findByText('The run ended: Completed')).toBeInTheDocument();
  expect(http.callsTo('POST', '/_/api/admin/jobs/replication%3Anightly/kill')).toHaveLength(0);
});

test('a failed object shows in the detail with its error', async () => {
  listed = [oneOff({ kind: 'copy', status: 'completed', progress: { processed: 1, bytes: 0, failed: 1, skipped: 0 }, detail: { dest_bucket: 'db-archive', dest_prefix: '', objects: 2 } })];
  http.on('GET', '/_/api/admin/jobs/maintenance%3A7/failures', json({ failures: [{ id: 1, occurred_at: 1_700_000_000, bucket: 'releases', object_key: 'gone.zip', error: 'NoSuchKey: the source object does not exist' }], total: 1 }));
  view('?job=maintenance%3A7');
  const failures = await screen.findByRole('heading', { name: 'Failures' });
  expect(failures).toBeInTheDocument();
  expect(await screen.findByText('releases/gone.zip')).toBeInTheDocument();
  expect(screen.getByText('NoSuchKey: the source object does not exist')).toBeInTheDocument();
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

test('an old link to a rule lists the runs of that rule', async () => {
  const navigate = view('?job=replication%3Anightly');
  await waitFor(() => expect(navigate).toHaveBeenCalledWith('/_/admin/jobs?ui=next&rule=replication%3Anightly', { replace: true }));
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

test('a rule run that the list does not hold is read from its rule, with no render loop', async () => {
  listed = [];
  movingClock();
  http.on('GET', '/_/api/admin/jobs/replication%3Anightly/runs', json({ runs: [entry(5, 'running'), entry(4, 'completed')] }));
  view('?job=replication%3Anightly%234');
  expect(await screen.findByRole('heading', { level: 1, name: /Replication · / })).toBeInTheDocument();
  await settled();
});

test('a rule run older than the newest 100 is not called gone', async () => {
  listed = [];
  http.on('GET', '/_/api/admin/jobs/replication%3Anightly/runs', json({ runs: Array.from({ length: 100 }, (_, i) => entry(500 - i, 'completed')) }));
  view('?job=replication%3Anightly%2312');
  expect(await screen.findByRole('heading', { name: 'This Run Is Older Than the Page Reads' })).toBeInTheDocument();
  expect(screen.queryByText(/no longer keeps it/)).toBeNull();
});

test('Stop Run sends the kill when this run is the newest running one', async () => {
  listed = [ruleRun()];
  http.on('GET', '/_/api/admin/jobs/replication%3Anightly/runs', json({ runs: [entry(4, 'running'), entry(3, 'completed')] }));
  http.on('POST', '/_/api/admin/jobs/replication%3Anightly/kill', json({ killing: true, instance_local: true }, 202));
  const user = userEvent.setup();
  view('?job=replication%3Anightly%234');
  await user.click(await screen.findByRole('button', { name: 'Stop Run…' }));
  await user.click(within(await screen.findByRole('alertdialog')).getByRole('button', { name: 'Stop Run' }));
  expect(await screen.findByText('The proxy is stopping the run')).toBeInTheDocument();
  expect(http.callsTo('POST', '/_/api/admin/jobs/replication%3Anightly/kill')).toHaveLength(1);
  // The run then ends completed: the kill went by rule name, so it may have stopped a newer run.
  listed = [ruleRun({ status: 'completed' })];
  await user.click(screen.getByRole('button', { name: 'Check Again' }));
  expect(await screen.findByText(/^The run ended: Completed\. The proxy stops the running run of a rule by the rule name/)).toBeInTheDocument();
});

test('Stop Run of a run already stopping follows that stop, and ends when the run ends', async () => {
  listed = [ruleRun()];
  http.on('GET', '/_/api/admin/jobs/replication%3Anightly/runs', json({ runs: [entry(4, 'cancelling')] }));
  const user = userEvent.setup();
  view('?job=replication%3Anightly%234');
  await user.click(await screen.findByRole('button', { name: 'Stop Run…' }));
  await user.click(within(await screen.findByRole('alertdialog')).getByRole('button', { name: 'Stop Run' }));
  expect(await screen.findByText('The proxy is stopping the run')).toBeInTheDocument();
  expect(screen.queryByText(/not running yet/)).toBeNull();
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
  listed = [oneOff({ status: 'queued', started_at: null, created_at: at - 10, progress: { processed: 0, bytes: 0, failed: 0, skipped: 0 } })];
  http.on('GET', '/_/api/admin/objects/jobs/7', json({ job: { id: 7, kind: 'delete', status: 'queued', not_before: at }, failures: [] }));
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

test('a waiting job whose start time the page could not read does not claim it waits for a worker', async () => {
  listed = [oneOff({ status: 'queued', started_at: null, progress: { processed: 0, bytes: 0, failed: 0, skipped: 0 } })];
  http.on('GET', '/_/api/admin/objects/jobs/7', json({ error: 'boom' }, 500));
  const user = userEvent.setup();
  view('?job=maintenance%3A7');
  await waitFor(() => expect(http.callsTo('GET', '/_/api/admin/objects/jobs/7')).toHaveLength(1));
  await user.click(await screen.findByRole('button', { name: 'Stop Job…' }));
  const dialog = await screen.findByRole('alertdialog');
  expect(dialog).toHaveTextContent(/^.*The job waits to start\. A stop/);
  expect(dialog).not.toHaveTextContent(/for a worker/);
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

  test('a Stop Run whose check read never answers ends at the deadline too, and sends no kill', async () => {
    listed = [ruleRun()];
    http.on('GET', '/_/api/admin/jobs/replication%3Anightly/runs', () => new Promise<Response>(() => undefined));
    const user = userEvent.setup({ advanceTimers: vi.advanceTimersByTime });
    view('?job=replication%3Anightly%234');
    await user.click(await screen.findByRole('button', { name: 'Stop Run…' }));
    await user.click(within(await screen.findByRole('alertdialog')).getByRole('button', { name: 'Stop Run' }));
    await act(() => vi.advanceTimersByTimeAsync(STOP_ANSWER_MS));
    await waitFor(() => expect(screen.queryByRole('alertdialog')).toBeNull());
    expect(screen.getByRole('button', { name: 'Retry Stop' })).toBeInTheDocument();
    expect(http.callsTo('POST', '/_/api/admin/jobs/replication%3Anightly/kill')).toHaveLength(0);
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
