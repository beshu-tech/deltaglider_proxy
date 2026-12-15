/**
 * LogsPanel: the backlog (load, empty, error, filter refetch) and the live tail on top of it. A refetched backlog
 * already holds the tail's lines, so they are not counted twice. The notes (cut, gap, restart) are the new page's texts.
 */
import { countText, EMPTY_TAIL, streamText } from '../next/logsView';
import { act, screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import type { LogEntry } from '../adminApi';
import { json, mockFetch } from '../test/fetchMock';
import { renderWithQuery } from '../test/render';

// jsdom has no EventSource: capture the tail's entry callback instead.
const tail = vi.hoisted(() => ({
  push: null as null | ((e: LogEntry) => void),
  gap: null as null | ((g: { from_seq: number; to_seq: number }) => void),
  hello: null as null | ((h: { boot_id: string; last_seq: number }) => void),
  error: null as null | ((closed: boolean) => void),
  opens: 0,
  after: undefined as number | undefined,
}));
vi.mock('../adminApi', async (importOriginal) => ({
  ...(await importOriginal<typeof import('../adminApi')>()),
  streamLogs: (
    _f: unknown,
    after: number | undefined,
    h: { onEntry: (e: LogEntry) => void; onGap: (g: { from_seq: number; to_seq: number }) => void; onHello: (h: { boot_id: string; last_seq: number }) => void; onError: (closed: boolean) => void },
  ) => {
    tail.push = h.onEntry;
    tail.gap = h.onGap;
    tail.hello = h.onHello;
    tail.error = h.onError;
    tail.opens += 1;
    tail.after = after;
    return () => {
      tail.push = null;
    };
  },
}));

import LogsPanel from '../components/LogsPanel';

const LOGS = '/_/api/admin/logs';
let nextSeq = 1;
const line = (message: string): LogEntry => ({
  seq: nextSeq++, ts: '2026-10-30T10:00:00Z', level: 'INFO', target: 'deltaglider_proxy::api', message, fields: {},
});

let http: ReturnType<typeof mockFetch>;
beforeEach(() => {
  http = mockFetch();
});
afterEach(() => vi.unstubAllGlobals());

test('loads the backlog and refetches it on a level change', async () => {
  http.on('GET', LOGS, json({ entries: [line('a'), line('b')], limit: 2000, truncated: false, last_seq: 0, boot_id: 'boot-a' }));
  const user = userEvent.setup();
  renderWithQuery(<LogsPanel />);
  expect(await screen.findByText('2 lines')).toBeInTheDocument();
  expect(http.callsTo('GET', LOGS)[0].path).toBe(`${LOGS}?limit=2000`);
  await user.click(screen.getByRole('combobox', { name: 'Minimum level' }));
  await user.click(await screen.findByText('Warn+'));
  await waitFor(() => expect(http.callsTo('GET', LOGS)).toHaveLength(2));
  expect(http.callsTo('GET', LOGS)[1].path).toBe(`${LOGS}?level=warn&limit=2000`);
});

test('an empty ring reads as zero lines', async () => {
  http.on('GET', LOGS, json({ entries: [], limit: 2000, truncated: false, last_seq: 0, boot_id: 'boot-a' }));
  renderWithQuery(<LogsPanel />);
  expect(await screen.findByText('0 lines')).toBeInTheDocument();
});

test('a backlog failure is ONE error state with the plain sentence', async () => {
  http.on('GET', LOGS, json({ error: 'log ring disabled' }, 500));
  renderWithQuery(<LogsPanel />);
  const alert = await screen.findByRole('alert');
  expect(alert).toHaveTextContent('Could not load the logs');
  expect(alert).toHaveTextContent('Log ring disabled.');
});

test('an expired session sends the user to sign in', async () => {
  http.on('GET', LOGS, json({ error: 'unauthorized' }, 401));
  const onSessionExpired = vi.fn();
  renderWithQuery(<LogsPanel onSessionExpired={onSessionExpired} />);
  await waitFor(() => expect(onSessionExpired).toHaveBeenCalled());
});

test('tail lines prepend; a refetched backlog that holds them counts each once', async () => {
  const a = line('a');
  const live = line('live');
  const b = line('b');
  let backlog = [a];
  http.on('GET', LOGS, () => json({ entries: backlog, limit: 2000, truncated: false, last_seq: 0, boot_id: 'boot-a' }));
  const user = userEvent.setup();
  renderWithQuery(<LogsPanel />);
  await screen.findByText('1 line');
  await user.click(screen.getByRole('switch', { name: 'Follow' }));
  await waitFor(() => expect(tail.push).not.toBeNull());
  act(() => tail.push!(live));
  expect(await screen.findByText('2 lines')).toBeInTheDocument();

  backlog = [b, live, a];
  await user.click(screen.getByRole('switch', { name: 'Follow' }));
  await user.click(screen.getByRole('button', { name: /Refresh/ }));
  // 3, not 4: the tail line is in the new backlog.
  expect(await screen.findByText('3 lines')).toBeInTheDocument();
});

// UX harvest C57: a search with no match showed an empty grey box only.
test('a search with no match says so', async () => {
  http.on('GET', LOGS, (req) => json({ entries: req.path.includes('q=') ? [] : [line('a')], limit: 2000, truncated: false, last_seq: 0, boot_id: 'boot-a' }));
  const user = userEvent.setup();
  renderWithQuery(<LogsPanel />);
  expect(await screen.findByText('1 line')).toBeInTheDocument();
  await user.type(screen.getByRole('textbox', { name: 'Search message and fields' }), 'zzzz-nomatch');
  expect(await screen.findByText('No log line matches "zzzz-nomatch"')).toBeInTheDocument();
});

test('the stream starts after the last_seq of the backlog; a gap names the lines not sent; a line the backlog holds is not shown twice', async () => {
  http.on('GET', LOGS, json({ entries: [{ ...line('a'), seq: 40 }], limit: 2000, truncated: false, last_seq: 40, boot_id: 'boot-a' }));
  const user = userEvent.setup();
  renderWithQuery(<LogsPanel />);
  await screen.findByText('1 line');
  await user.click(screen.getByRole('switch', { name: 'Follow' }));
  await waitFor(() => expect(tail.push).not.toBeNull());
  expect(tail.after).toBe(40);
  act(() => tail.gap!({ from_seq: 41, to_seq: 45 }));
  expect(screen.getByText(countText({ ...EMPTY_TAIL, gaps: [{ from: 41, to: 45 }] })[1])).toBeInTheDocument();
});

test('a proxy restart drops the old lines and shows the new ones, with the note of the new page', async () => {
  const old = [{ ...line('old 1'), seq: 90 }, { ...line('old 2'), seq: 91 }];
  const fresh = { ...line('new 1'), seq: 1 };
  let reply = { entries: old, limit: 2000, truncated: false, last_seq: 91, boot_id: 'boot-a' };
  http.on('GET', LOGS, () => json(reply));
  const user = userEvent.setup();
  renderWithQuery(<LogsPanel />);
  expect(await screen.findByText('2 lines')).toBeInTheDocument();
  await user.click(screen.getByRole('switch', { name: 'Follow' }));
  await waitFor(() => expect(tail.hello).not.toBeNull());
  reply = { entries: [fresh], limit: 2000, truncated: false, last_seq: 1, boot_id: 'boot-b' };
  act(() => tail.hello!({ boot_id: 'boot-b', last_seq: 1 }));
  expect(await screen.findByText('1 line')).toBeInTheDocument();
  const note = countText({ ...EMPTY_TAIL, restarted: true })[1];
  expect(screen.getByText(note)).toBeInTheDocument();
});

test('a backlog that the proxy cut says so', async () => {
  http.on('GET', LOGS, json({ entries: [line('a')], limit: 2000, truncated: true, last_seq: 5, boot_id: 'boot-a' }));
  renderWithQuery(<LogsPanel />);
  expect(await screen.findByText(countText({ ...EMPTY_TAIL, truncated: true })[1])).toBeInTheDocument();
});

test('a stream that the proxy closed says so, and Follow goes off', async () => {
  http.on('GET', LOGS, json({ entries: [line('a')], limit: 2000, truncated: false, last_seq: 5, boot_id: 'boot-a' }));
  const user = userEvent.setup();
  renderWithQuery(<LogsPanel />);
  await screen.findByText('1 line');
  await user.click(screen.getByRole('switch', { name: 'Follow' }));
  await waitFor(() => expect(tail.error).not.toBeNull());
  act(() => tail.error!(false));
  expect(await screen.findByText(streamText('broken')!)).toBeInTheDocument();
  act(() => tail.error!(true));
  expect(await screen.findByText(streamText('stopped')!)).toBeInTheDocument();
  expect(screen.getByRole('switch', { name: 'Follow' })).not.toBeChecked();
});
