import { render, screen, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { beforeEach, expect, test, vi } from 'vitest';
import { ToastProvider } from '../kit/Toast';
import { useToast } from '../kit/toastContext';
import { useDelayedDelete } from '../next/useDelayedDelete';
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
  // The server got the start at once and runs the job 10 s later; its answer comes after 12 s.
  vi.setSystemTime(pressed + 12_000);
  answer(json({ job_id: 7, id: 'maintenance:7', not_before: Math.floor(pressed / 1000) + 10 }, 202));
  expect(await within(screen.getByRole('status')).findByText('1 object deleted')).toBeInTheDocument();
  expect(shown).toEqual(['1 object deleted']);
  vi.useRealTimers();
});

test('another session\'s waiting delete gets no notice, and Ctrl+Z does not cancel it', async () => {
  function Viewer({ jobs }: { jobs: unknown[] }) {
    const toast = useToast();
    const { announcePending } = useDelayedDelete({ toast, refresh: () => {}, onSignIn: () => {} });
    return <button onClick={() => announcePending(jobs as Parameters<typeof announcePending>[0])}>poll</button>;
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
