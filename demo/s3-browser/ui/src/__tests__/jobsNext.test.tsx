import { screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { RouterProvider } from 'react-aria-components';
import { beforeEach, expect, test, vi } from 'vitest';
import type { JobRunEntry, RunEntry } from '../adminApi';
import { ToastProvider } from '../kit/Toast';
import { JobsList } from '../next/JobsPage';
import { json, mockFetch } from '../test/fetchMock';
import { renderWithQuery } from '../test/render';

const RUNS = '/_/api/admin/jobs/runs';
let http: ReturnType<typeof mockFetch>;
let listed: RunEntry[];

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
  http.on('GET', /\/_\/api\/admin\/jobs\/[^/]+\/failures/, json({ failures: [], total: 0 }));
});

const view = (search = '', navigate = vi.fn()) => {
  renderWithQuery(
    <RouterProvider navigate={vi.fn()}>
      <ToastProvider>
        <JobsList search={search} navigate={navigate} onSessionExpired={vi.fn()} />
      </ToastProvider>
    </RouterProvider>,
  );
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

test('an old link to a rule opens the rule page', async () => {
  const navigate = view('?job=replication%3Anightly');
  await waitFor(() => expect(navigate).toHaveBeenCalledWith('/_/admin/storage/replication?ui=next', { replace: true }));
});
