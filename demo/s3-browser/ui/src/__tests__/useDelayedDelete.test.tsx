import { render, screen, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { beforeEach, expect, test, vi } from 'vitest';
import { ToastProvider } from '../kit/Toast';
import { useToast } from '../kit/toastContext';
import { useDelayedDelete } from '../next/useDelayedDelete';
import { ASYNC_WAIT_MS } from '../test/render';
import { json, mockFetch, type RecordedRequest } from '../test/fetchMock';

const BUCKET_STATUS = '/_/api/admin/jobs/bucket/releases';
const nowSecs = () => Math.floor(Date.now() / 1000);
const waiting = (over: Record<string, unknown> = {}) => ({
  id: 7, kind: 'delete', bucket: 'releases', status: 'queued', phase: 'deleting', objects_total: 1, objects_done: 0, objects_skipped: 0,
  objects_failed: 0, bytes_done: 0, percent: null, triggered_by: 'dana', may_cancel: true, own: true,
  not_before: nowSecs() + 10, created_at: nowSecs(), started_at: null, finished_at: null, ...over,
});

let http: ReturnType<typeof mockFetch>;
beforeEach(() => {
  http = mockFetch();
  http.on('POST', '/_/api/admin/jobs', json({ job_id: 7, id: 'maintenance:7', not_before: nowSecs() + 10 }, 202));
  http.on('POST', '/_/api/admin/objects/jobs/7/cancel', json({ status: 'cancelled' }));
});
const cancels = () => http.calls.filter((c: RecordedRequest) => c.path === '/_/api/admin/objects/jobs/7/cancel');

function Harness() {
  const toast = useToast();
  const { start } = useDelayedDelete({ toast, refresh: () => {}, onSignIn: () => {} });
  return (
    <>
      <button onClick={() => void start('releases', [{ key: 'a.txt', etag: '"e-a"' }])}>delete</button>
      <button onClick={() => toast({ title: 'Link copied' })}>other</button>
    </>
  );
}

async function deleteThenReplace() {
  render(
    <ToastProvider>
      <Harness />
    </ToastProvider>,
  );
  const user = userEvent.setup();
  const region = screen.getByRole('status');
  await user.click(screen.getByText('delete'));
  await within(region).findByRole('button', { name: 'Undo' });
  await user.click(screen.getByText('other'));
  expect(region).toHaveTextContent('Link copied');
  await user.click(within(region).getByRole('button', { name: 'Close' }));
  return { user, region };
}

test('when another toast replaced the Undo toast, the waiting delete comes back with Undo once it leaves', async () => {
  http.on('GET', BUCKET_STATUS, json({ active: null, writes_blocked: false, bulk: [waiting()] }));
  const { user, region } = await deleteThenReplace();
  expect(await within(region).findByText(/^1 object will be deleted at /)).toBeInTheDocument();
  await user.click(within(region).getByRole('button', { name: 'Undo' }));
  expect(await within(region).findByText('Delete undone')).toBeInTheDocument();
  expect(cancels()).toHaveLength(1);
});

test('a delete that no longer waits on the server does not come back', async () => {
  http.on('GET', BUCKET_STATUS, json({ active: null, writes_blocked: false, bulk: [] }));
  const { region } = await deleteThenReplace();
  await vi.waitFor(() => expect(http.calls.some((c: RecordedRequest) => c.path === BUCKET_STATUS)).toBe(true));
  await Promise.resolve();
  expect(region).toBeEmptyDOMElement();
});

test('a start that answers after the delay offers no Undo; the result comes when the job ends', async () => {
  vi.useFakeTimers({ toFake: ['Date'] });
  const pressed = Date.now();
  let answer: (r: Response) => void = () => {};
  http.on('POST', '/_/api/admin/jobs', () => new Promise<Response>((resolve) => (answer = resolve)));
  http.on('GET', '/_/api/admin/objects/jobs/7', json({ job: waiting({ status: 'completed', objects_done: 1, finished_at: nowSecs() }) }));
  const shown: string[] = [];
  function Spy() {
    const show = useToast();
    const { start } = useDelayedDelete({ toast: (t) => { shown.push(`${t.title}${t.action ? ` [${t.action.label}]` : ''}`); show(t); }, refresh: () => {}, onSignIn: () => {} });
    return <button onClick={() => void start('releases', [{ key: 'a.txt' }])}>delete</button>;
  }
  render(
    <ToastProvider>
      <Spy />
    </ToastProvider>,
  );
  await userEvent.setup().click(screen.getByText('delete'));
  await vi.waitFor(() => expect(http.calls.some((c: RecordedRequest) => c.method === 'POST')).toBe(true));
  // The server got the start at once and runs the job 30 s later; its answer comes after 32 s.
  vi.setSystemTime(pressed + 32_000);
  answer(json({ job_id: 7, id: 'maintenance:7', not_before: Math.floor(pressed / 1000) + 30 }, 202));
  expect(await within(screen.getByRole('status')).findByText('1 object deleted')).toBeInTheDocument();
  expect(shown).toEqual(['1 object deleted']);
  vi.useRealTimers();
});

for (const status of [404, 403, 401]) test(`a job that the session can no longer read (${status}) ends the wait at once with a result toast, not after two minutes`, async () => {
  vi.useFakeTimers({ toFake: ['Date'] });
  const pressed = Date.now();
  let answer: (r: Response) => void = () => {};
  http.on('POST', '/_/api/admin/jobs', () => new Promise<Response>((resolve) => (answer = resolve)));
  http.on('GET', '/_/api/admin/objects/jobs/7', json({ error: 'gone', entity: 'job' }, status));
  function Spy() {
    const { start } = useDelayedDelete({ toast: useToast(), refresh: () => {}, onSignIn: () => {} });
    return <button onClick={() => void start('releases', [{ key: 'a.txt' }])}>delete</button>;
  }
  render(
    <ToastProvider>
      <Spy />
    </ToastProvider>,
  );
  await userEvent.setup().click(screen.getByText('delete'));
  await vi.waitFor(() => expect(http.calls.some((c: RecordedRequest) => c.method === 'POST')).toBe(true));
  vi.setSystemTime(pressed + 32_000);
  answer(json({ job_id: 7, id: 'maintenance:7', not_before: Math.floor(pressed / 1000) + 30 }, 202));
  expect(await within(screen.getByRole('status')).findByText(/outcome of the delete is unknown/)).toBeInTheDocument();
  expect(http.calls.filter((c: RecordedRequest) => c.path === '/_/api/admin/objects/jobs/7')).toHaveLength(1);
  vi.useRealTimers();
});

test('another session\'s waiting delete gets no notice, and Ctrl+Z does not cancel it', async () => {
  function Viewer({ jobs }: { jobs: unknown[] }) {
    const toast = useToast();
    const { announcePending } = useDelayedDelete({ toast, refresh: () => {}, onSignIn: () => {} });
    return <button onClick={() => announcePending('releases', jobs as Parameters<typeof announcePending>[1])}>poll</button>;
  }
  const user = userEvent.setup();
  const { rerender } = render(
    <ToastProvider>
      <Viewer jobs={[waiting({ own: false })]} />
    </ToastProvider>,
  );
  await user.click(screen.getByText('poll'));
  await user.keyboard('{Control>}z{/Control}');
  expect(screen.getByRole('status')).toBeEmptyDOMElement();
  expect(cancels()).toHaveLength(0);
  rerender(
    <ToastProvider>
      <Viewer jobs={[waiting({ own: true })]} />
    </ToastProvider>,
  );
  await user.click(screen.getByText('poll'));
  expect(await within(screen.getByRole('status')).findByText(/^1 object will be deleted at /)).toBeInTheDocument();
});

const starts = () => http.calls.filter((c: RecordedRequest) => c.method === 'POST' && c.path === '/_/api/admin/jobs');
const requestIdOf = (c: RecordedRequest) => (c.body as { params: { request_id?: string } }).params.request_id;

function TwoDeletes() {
  const toast = useToast();
  const { start } = useDelayedDelete({ toast, refresh: () => {}, onSignIn: () => {} });
  return (
    <>
      <button onClick={() => void start('releases', [{ key: 'a.txt' }])}>delete A</button>
      <button onClick={() => void start('releases', [{ key: 'b.txt' }])}>delete B</button>
    </>
  );
}

test('a start with no answer never takes the job of an earlier delete', async () => {
  render(
    <ToastProvider>
      <TwoDeletes />
    </ToastProvider>,
  );
  const user = userEvent.setup();
  const region = screen.getByRole('status');
  await user.click(screen.getByText('delete A'));
  await within(region).findByRole('button', { name: 'Undo' });
  const a = requestIdOf(starts()[0]);
  // B's start never reached the server: the bucket lists only A's job, made a moment ago.
  http.on('POST', '/_/api/admin/jobs', json({ error: 'bad gateway' }, 502));
  http.on('GET', BUCKET_STATUS, json({ active: null, writes_blocked: false, bulk: [waiting({ request_id: a })] }));
  await user.click(screen.getByText('delete B'));
  expect(await within(region).findByText('The server did not answer, so the delete may or may not run')).toBeInTheDocument();
  expect(within(region).queryByRole('button', { name: 'Undo' })).toBeNull();
  await user.keyboard('{Control>}z{/Control}');
  expect(cancels()).toHaveLength(0);
  expect(requestIdOf(starts()[1])).not.toBe(a);
});

test('a start with no answer finds its job by request id even when the clocks disagree', async () => {
  http.on('POST', '/_/api/admin/objects/jobs/8/cancel', json({ status: 'cancelled' }));
  http.on('POST', '/_/api/admin/jobs', json({ error: 'gateway timeout' }, 504));
  // The server clock is far behind: B's job looks old; another own job looks new.
  http.on('GET', BUCKET_STATUS, (req) => {
    void req;
    const b = requestIdOf(starts()[0]);
    return json({
      active: null, writes_blocked: false,
      bulk: [waiting({ id: 9, request_id: 'other-press', created_at: nowSecs() }), waiting({ id: 8, request_id: b, created_at: nowSecs() - 3600 })],
    });
  });
  render(
    <ToastProvider>
      <TwoDeletes />
    </ToastProvider>,
  );
  const user = userEvent.setup();
  const region = screen.getByRole('status');
  await user.click(screen.getByText('delete B'));
  await user.click(await within(region).findByRole('button', { name: 'Undo' }));
  expect(await within(region).findByText('Delete undone')).toBeInTheDocument();
  expect(http.calls.filter((c: RecordedRequest) => c.path.endsWith('/cancel')).map((c) => c.path)).toEqual(['/_/api/admin/objects/jobs/8/cancel']);
});

test('Retry after no answer sends the same request id, so the server makes no second job', async () => {
  http.on('POST', '/_/api/admin/jobs', json({ error: 'bad gateway' }, 502));
  http.on('GET', BUCKET_STATUS, json({ active: null, writes_blocked: false, bulk: [] }));
  render(
    <ToastProvider>
      <TwoDeletes />
    </ToastProvider>,
  );
  const user = userEvent.setup();
  const region = screen.getByRole('status');
  await user.click(screen.getByText('delete A'));
  await user.click(await within(region).findByRole('button', { name: 'Retry' }));
  await vi.waitFor(() => expect(starts()).toHaveLength(2));
  expect(requestIdOf(starts()[1])).toBe(requestIdOf(starts()[0]));
  expect(requestIdOf(starts()[0])).toMatch(/^[0-9a-f]{32}$/);
});

test('a Retry that the server answers with the first job keeps the first press\'s deadline', async () => {
  vi.useFakeTimers({ toFake: ['Date'] });
  const pressed = Date.now();
  http.on('POST', '/_/api/admin/jobs', json({ error: 'bad gateway' }, 502));
  http.on('GET', BUCKET_STATUS, json({ active: null, writes_blocked: false, bulk: [] }));
  http.on('GET', '/_/api/admin/objects/jobs/7', json({ job: waiting({ status: 'completed', objects_done: 1, finished_at: nowSecs() }) }));
  const shown: string[] = [];
  function Spy() {
    const show = useToast();
    const { start } = useDelayedDelete({ toast: (t) => { shown.push(`${t.title}${t.action ? ` [${t.action.label}]` : ''}`); show(t); }, refresh: () => {}, onSignIn: () => {} });
    return <button onClick={() => void start('releases', [{ key: 'a.txt' }])}>delete</button>;
  }
  render(
    <ToastProvider>
      <Spy />
    </ToastProvider>,
  );
  const user = userEvent.setup();
  const region = screen.getByRole('status');
  await user.click(screen.getByText('delete'));
  const retry = await within(region).findByRole('button', { name: 'Retry' });
  // The first start did reach the server; the Retry comes after that job's delay.
  vi.setSystemTime(pressed + 31_000);
  http.on('POST', '/_/api/admin/jobs', json({ job_id: 7, id: 'maintenance:7', not_before: Math.floor(pressed / 1000) + 30, repeat: true }, 200));
  await user.click(retry);
  expect(await within(region).findByText('1 object deleted')).toBeInTheDocument();
  expect(shown.filter((t) => t.endsWith('[Undo]'))).toEqual([]);
  vi.useRealTimers();
});

/** Delete a.txt, press Undo with `cancel` as the answer and `job` as the job read; the toast that follows. */
async function undoWith(cancel: Response, job: Response | null) {
  http.on('POST', '/_/api/admin/objects/jobs/7/cancel', cancel);
  if (job) http.on('GET', '/_/api/admin/objects/jobs/7', job);
  else http.on('GET', '/_/api/admin/objects/jobs/7', json({ error: 'bad gateway' }, 502));
  render(
    <ToastProvider>
      <Harness />
    </ToastProvider>,
  );
  const user = userEvent.setup();
  const region = screen.getByRole('status');
  await user.click(screen.getByText('delete'));
  await user.click(await within(region).findByRole('button', { name: 'Undo' }));
  return region;
}

const jobRead = (over: Record<string, unknown>) => json({ job: waiting(over), failures: [] });

test('a 409 on cancel reads the job: cancelled elsewhere is undone', async () => {
  const region = await undoWith(json({ error: 'job is not active' }, 409), jobRead({ status: 'cancelled', finished_at: nowSecs() }));
  expect(await within(region).findByText('Delete undone')).toBeInTheDocument();
});

test('a 409 on cancel reads the job: a job that ran says how many objects went', async () => {
  const region = await undoWith(json({ error: 'job is not active' }, 409), jobRead({ status: 'completed', objects_done: 1, finished_at: nowSecs() }));
  expect(await within(region).findByText('Undo came too late: 1 object was deleted')).toBeInTheDocument();
});

test('a cancel with no answer that did land says undone, not that the objects will be deleted', async () => {
  const region = await undoWith(json({ error: 'bad gateway' }, 502), jobRead({ status: 'cancelled', finished_at: nowSecs() }));
  expect(await within(region).findByText('Delete undone')).toBeInTheDocument();
});

test('a cancel with no answer that did not land offers Retry until the deadline', async () => {
  const region = await undoWith(json({ error: 'gateway timeout' }, 504), jobRead({ status: 'queued' }));
  expect(await within(region).findByText(/^The server did not answer the Undo; the objects will be deleted at /)).toBeInTheDocument();
  expect(within(region).getByRole('button', { name: 'Retry' })).toBeInTheDocument();
});

test('a cancel with no answer and no job read keeps Retry until the deadline: the job may still wait', async () => {
  const region = await undoWith(json({ error: 'bad gateway' }, 502), null);
  expect(await within(region).findByText(/^The server did not answer the Undo; the objects will be deleted at /)).toBeInTheDocument();
  expect(within(region).getByRole('button', { name: 'Retry' })).toBeInTheDocument();
});

test('a cancel with no answer after the deadline and no job read says unknown, not that the delete ran', async () => {
  vi.useFakeTimers({ toFake: ['Date'] });
  const pressed = Date.now();
  // The gateway gives up 40 s later: the deadline is long gone when the answer comes.
  const late = () => {
    vi.setSystemTime(pressed + 40_000);
    return Promise.resolve(json({ error: 'gateway timeout' }, 504));
  };
  try {
    const region = await undoWith(late as unknown as Response, null);
    expect(await within(region).findByText('Undo may have come too late; the list shows what the server holds')).toBeInTheDocument();
    expect(within(region).queryByText(/the delete ran/)).toBeNull();
  } finally {
    vi.useRealTimers();
  }
});

test('a job that ends cancelled with no Undo answer seen says the delete is undone', async () => {
  vi.useFakeTimers({ toFake: ['Date'] });
  const pressed = Date.now();
  // The start answers after the delay, so no Undo toast shows; the job read then says cancelled.
  http.on('POST', '/_/api/admin/jobs', (() => {
    vi.setSystemTime(pressed + 31_000);
    return Promise.resolve(json({ job_id: 7, id: 'maintenance:7', not_before: Math.floor(pressed / 1000) + 30 }, 202));
  }) as unknown as Response);
  http.on('GET', '/_/api/admin/objects/jobs/7', jobRead({ status: 'cancelled', finished_at: nowSecs() }));
  try {
    render(
      <ToastProvider>
        <Harness />
      </ToastProvider>,
    );
    const region = screen.getByRole('status');
    await userEvent.setup().click(screen.getByText('delete'));
    expect(await within(region).findByText('Delete undone')).toBeInTheDocument();
  } finally {
    vi.useRealTimers();
  }
});

test('a 409 on cancel and no job read says the outcome is unknown', async () => {
  const region = await undoWith(json({ error: 'job is not active' }, 409), null);
  expect(await within(region).findByText('Undo may have come too late; the list shows what the server holds')).toBeInTheDocument();
});

test('rows of a delete that another tab cancelled come back at the next poll, not at the deadline', async () => {
  http.on('GET', '/_/api/admin/objects/jobs/7', json({ job: waiting({ status: 'cancelled', finished_at: nowSecs() }), failures: [] }));
  function Page({ jobs }: { jobs: unknown[] }) {
    const toast = useToast();
    const { start, isHidden, announcePending } = useDelayedDelete({ toast, refresh: () => {}, onSignIn: () => {} });
    return (
      <>
        <button onClick={() => void start('releases', [{ key: 'a.txt' }])}>delete</button>
        <button onClick={() => announcePending('releases', jobs as Parameters<typeof announcePending>[1])}>poll</button>
        <span>{isHidden('releases', 'a.txt') ? 'hidden' : 'shown'}</span>
      </>
    );
  }
  const user = userEvent.setup();
  const page = (jobs: unknown[]) => (
    <ToastProvider>
      <Page jobs={jobs} />
    </ToastProvider>
  );
  const { rerender } = render(page([]));
  await user.click(screen.getByText('delete'));
  expect(await screen.findByText('hidden')).toBeInTheDocument();
  // Not yet listed by the poll: no look, the rows stay hidden.
  await user.click(screen.getByText('poll'));
  rerender(page([waiting()]));
  await user.click(screen.getByText('poll'));
  expect(http.calls.some((c: RecordedRequest) => c.path === '/_/api/admin/objects/jobs/7')).toBe(false);
  // Listed, then gone before its deadline: one look, and the server says cancelled.
  rerender(page([]));
  await user.click(screen.getByText('poll'));
  expect(await screen.findByText('shown')).toBeInTheDocument();
});

test('a job that left the poll but was not cancelled keeps its rows hidden', async () => {
  http.on('GET', '/_/api/admin/objects/jobs/7', json({ job: waiting({ status: 'running' }), failures: [] }));
  function Page({ jobs }: { jobs: unknown[] }) {
    const toast = useToast();
    const { start, isHidden, announcePending } = useDelayedDelete({ toast, refresh: () => {}, onSignIn: () => {} });
    return (
      <>
        <button onClick={() => void start('releases', [{ key: 'a.txt' }])}>delete</button>
        <button onClick={() => announcePending('releases', jobs as Parameters<typeof announcePending>[1])}>poll</button>
        <span>{isHidden('releases', 'a.txt') ? 'hidden' : 'shown'}</span>
      </>
    );
  }
  const user = userEvent.setup();
  const page = (jobs: unknown[]) => (
    <ToastProvider>
      <Page jobs={jobs} />
    </ToastProvider>
  );
  const { rerender } = render(page([waiting()]));
  await user.click(screen.getByText('delete'));
  await user.click(screen.getByText('poll'));
  rerender(page([]));
  await user.click(screen.getByText('poll'));
  await vi.waitFor(() => expect(http.calls.filter((c: RecordedRequest) => c.path === '/_/api/admin/objects/jobs/7')).toHaveLength(1));
  await Promise.resolve();
  expect(screen.getByText('hidden')).toBeInTheDocument();
});

/** A page with the hidden state of a.txt and a count of listing reads. */
function HiddenPage({ jobs, reads }: { jobs: unknown[]; reads: { n: number } }) {
  const toast = useToast();
  const { start, isHidden, announcePending } = useDelayedDelete({ toast, refresh: () => void reads.n++, onSignIn: () => {} });
  return (
    <>
      <button onClick={() => void start('releases', [{ key: 'a.txt' }])}>delete</button>
      <button onClick={() => announcePending('releases', jobs as Parameters<typeof announcePending>[1])}>poll</button>
      <span>{isHidden('releases', 'a.txt') ? 'hidden' : 'shown'}</span>
    </>
  );
}

test('a job cancelled elsewhere after it deleted objects does not bring their rows back; the list is read again', async () => {
  http.on('GET', '/_/api/admin/objects/jobs/7', json({ job: waiting({ status: 'cancelled', objects_done: 1, finished_at: nowSecs() }), failures: [] }));
  const reads = { n: 0 };
  const user = userEvent.setup();
  const page = (jobs: unknown[]) => (
    <ToastProvider>
      <HiddenPage jobs={jobs} reads={reads} />
    </ToastProvider>
  );
  const { rerender } = render(page([waiting()]));
  await user.click(screen.getByText('delete'));
  await user.click(screen.getByText('poll'));
  rerender(page([]));
  await user.click(screen.getByText('poll'));
  await vi.waitFor(() => expect(reads.n).toBe(1));
  expect(screen.getByText('hidden')).toBeInTheDocument();
});

test('the end of a followed job that was cancelled after it deleted objects keeps their rows hidden', async () => {
  vi.useFakeTimers({ toFake: ['Date'] });
  const pressed = Date.now();
  let answer: (r: Response) => void = () => {};
  http.on('POST', '/_/api/admin/jobs', () => new Promise<Response>((resolve) => (answer = resolve)));
  http.on('GET', '/_/api/admin/objects/jobs/7', json({ job: waiting({ status: 'cancelled', objects_done: 1, finished_at: nowSecs() }), failures: [] }));
  const reads = { n: 0 };
  render(
    <ToastProvider>
      <HiddenPage jobs={[]} reads={reads} />
    </ToastProvider>,
  );
  await userEvent.setup().click(screen.getByText('delete'));
  await vi.waitFor(() => expect(http.calls.some((c: RecordedRequest) => c.method === 'POST')).toBe(true));
  // The answer comes after the delay, so the follow looks at once (1 s later).
  vi.setSystemTime(pressed + 32_000);
  answer(json({ job_id: 7, id: 'maintenance:7', not_before: Math.floor(pressed / 1000) + 30 }, 202));
  await vi.waitFor(() => expect(reads.n).toBe(1), { timeout: ASYNC_WAIT_MS });
  expect(screen.getByText('hidden')).toBeInTheDocument();
  vi.useRealTimers();
});

test('a late Retry whose first start never reached the server offers Undo for the new job\'s own delay', async () => {
  vi.useFakeTimers({ toFake: ['Date'] });
  const pressed = Date.now();
  http.on('POST', '/_/api/admin/jobs', json({ error: 'bad gateway' }, 502));
  http.on('GET', BUCKET_STATUS, json({ active: null, writes_blocked: false, bulk: [] }));
  render(
    <ToastProvider>
      <Harness />
    </ToastProvider>,
  );
  const user = userEvent.setup();
  const region = screen.getByRole('status');
  await user.click(screen.getByText('delete'));
  const retry = await within(region).findByRole('button', { name: 'Retry' });
  // The Retry comes after the first press's delay; the server makes a new job that waits 30 s from now.
  vi.setSystemTime(pressed + 35_000);
  http.on('POST', '/_/api/admin/jobs', json({ job_id: 7, id: 'maintenance:7', not_before: Math.floor(pressed / 1000) + 65 }, 202));
  await user.click(retry);
  expect(await within(region).findByRole('button', { name: 'Undo' })).toBeInTheDocument();
  vi.useRealTimers();
});

test.each([
  ['cancelled before it deleted anything', { status: 'cancelled', objects_done: 0 }, 'Delete undone'],
  ['completed', { status: 'completed', objects_done: 1 }, '1 object deleted'],
])('a repeat of a job that no longer waits says what the job did: %s', async (_name, end, title) => {
  http.on('POST', '/_/api/admin/jobs', json({ job_id: 7, id: 'maintenance:7', repeat: true }, 200));
  http.on('GET', '/_/api/admin/objects/jobs/7', json({ job: waiting({ ...end, finished_at: nowSecs() }), failures: [] }));
  const shown: string[] = [];
  function Spy() {
    const show = useToast();
    const { start } = useDelayedDelete({ toast: (t) => { shown.push(t.title); show(t); }, refresh: () => {}, onSignIn: () => {} });
    return <button onClick={() => void start('releases', [{ key: 'a.txt' }])}>delete</button>;
  }
  render(
    <ToastProvider>
      <Spy />
    </ToastProvider>,
  );
  await userEvent.setup().click(screen.getByText('delete'));
  expect(await within(screen.getByRole('status')).findByText(title)).toBeInTheDocument();
  expect(shown).toEqual([title]);
});

test('the Undo toast lasts the 30 s of the job, so its countdown is true (R41-3)', async () => {
  const shown: Array<{ until?: number; holdUntil?: number }> = [];
  function Spy() {
    const show = useToast();
    const { start } = useDelayedDelete({ toast: (t) => { shown.push({ until: t.until, holdUntil: t.holdUntil }); show(t); }, refresh: () => {}, onSignIn: () => {} });
    return <button onClick={() => void start('releases', [{ key: 'a.txt' }])}>delete</button>;
  }
  http.on('POST', '/_/api/admin/jobs', json({ job_id: 7, id: 'maintenance:7', not_before: nowSecs() + 30 }, 202));
  render(
    <ToastProvider>
      <Spy />
    </ToastProvider>,
  );
  const before = Date.now();
  await userEvent.setup().click(screen.getByText('delete'));
  await within(screen.getByRole('status')).findByRole('button', { name: 'Undo' });
  const sent = http.calls.find((c: RecordedRequest) => c.method === 'POST')!.body as { params: { delay_secs: number } };
  expect(sent.params.delay_secs).toBe(30);
  const { until, holdUntil } = shown[0];
  expect(until! - before).toBeGreaterThanOrEqual(29_000);
  expect(until! - before).toBeLessThan(31_500);
  expect(holdUntil! - before).toBeGreaterThanOrEqual(29_000);
  expect(holdUntil! - before).toBeLessThan(31_500);
});

test('the result of one delete never replaces the Undo toast of another that still waits', async () => {
  // Job 7 runs at once (no wait) and ends after one look; job 8 waits for its Undo.
  http.on('POST', '/_/api/admin/jobs', (req) => {
    const keys = (req.body as { params: { keys: string[] } }).params.keys;
    return keys.length === 2 ? json({ job_id: 7, id: 'maintenance:7' }, 202) : json({ job_id: 8, id: 'maintenance:8', not_before: nowSecs() + 30 }, 202);
  });
  http.on('GET', '/_/api/admin/objects/jobs/7', json({ job: waiting({ status: 'completed', objects_total: 2, objects_done: 2, finished_at: nowSecs() }), failures: [] }));
  function Pair() {
    const toast = useToast();
    const { start } = useDelayedDelete({ toast, refresh: () => {}, onSignIn: () => {} });
    return (
      <>
        <button onClick={() => void start('releases', [{ key: 'a.txt' }, { key: 'b.txt' }])}>delete two</button>
        <button onClick={() => void start('releases', [{ key: 'c.txt' }])}>delete one</button>
      </>
    );
  }
  render(
    <ToastProvider>
      <Pair />
    </ToastProvider>,
  );
  const user = userEvent.setup();
  const region = screen.getByRole('status');
  await user.click(screen.getByText('delete two'));
  await user.click(screen.getByText('delete one'));
  await within(region).findByRole('button', { name: 'Undo' });
  // Job 7 ends about a second later: its result waits for the Undo of job 8.
  await vi.waitFor(() => expect(http.calls.some((c: RecordedRequest) => c.path === '/_/api/admin/objects/jobs/7')).toBe(true), { timeout: ASYNC_WAIT_MS });
  await new Promise((r) => setTimeout(r, 100));
  expect(within(region).getByRole('button', { name: 'Undo' })).toBeInTheDocument();
  expect(region).toHaveTextContent('1 object deleted');
  expect(region).not.toHaveTextContent('2 objects deleted');
  // The Undo of job 8 still works, and the held result comes after it.
  http.on('POST', '/_/api/admin/objects/jobs/8/cancel', json({ status: 'cancelled' }));
  await user.click(within(region).getByRole('button', { name: 'Undo' }));
  expect(await within(region).findByText('2 objects deleted; Delete undone')).toBeInTheDocument();
});

test('Ctrl+Z undoes the delete for the whole window after the Undo toast left, and the row comes back (R41-3)', async () => {
  function Rows() {
    const toast = useToast();
    const { start, isHidden } = useDelayedDelete({ toast, refresh: () => {}, onSignIn: () => {} });
    return (
      <>
        <button onClick={() => void start('releases', [{ key: 'a.txt', etag: '"e-a"' }])}>delete</button>
        {!isHidden('releases', 'a.txt') && <p>row a.txt</p>}
      </>
    );
  }
  render(
    <ToastProvider>
      <Rows />
    </ToastProvider>,
  );
  const user = userEvent.setup();
  const region = screen.getByRole('status');
  await user.click(screen.getByText('delete'));
  await within(region).findByRole('button', { name: 'Undo' });
  expect(screen.queryByText('row a.txt')).toBeNull();
  await user.click(within(region).getByRole('button', { name: 'Close' }));
  expect(within(region).queryByRole('button', { name: 'Undo' })).toBeNull();
  await user.keyboard('{Control>}z{/Control}');
  await vi.waitFor(() => expect(cancels()).toHaveLength(1));
  expect(await screen.findByText('row a.txt')).toBeInTheDocument();
  expect(await within(region).findByText('Delete undone')).toBeInTheDocument();
  // A second press finds nothing to undo.
  await user.keyboard('{Control>}z{/Control}');
  expect(cancels()).toHaveLength(1);
});
