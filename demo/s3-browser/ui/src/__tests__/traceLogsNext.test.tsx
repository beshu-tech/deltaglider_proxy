import { act, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import type { ReactElement } from 'react';
import { RouterProvider } from 'react-aria-components';
import { afterEach, beforeEach, describe, expect, test, vi } from 'vitest';
import { ToastProvider } from '../kit/Toast';
import { LogsView } from '../next/LogsPage';
import { TraceView } from '../next/TracePage';
import { json, mockFetch } from '../test/fetchMock';
import { renderWithQuery } from '../test/render';

let http: ReturnType<typeof mockFetch>;

beforeEach(() => {
  http = mockFetch();
});

const screenOf = (ui: ReactElement) =>
  renderWithQuery(
    <RouterProvider navigate={vi.fn()}>
      <ToastProvider>{ui}</ToastProvider>
    </RouterProvider>,
  );

describe('Request Rule Tester', () => {
  afterEach(() => {
    vi.unstubAllGlobals();
  });
  const ANSWER = {
    resolved: { method: 'GET', bucket: 'releases', key: 'v1.zip', list_prefix: null, authenticated: false, source_ip: '203.0.113.5' },
    admission: { decision: 'deny', matched: 'block-lan' },
    anonymous_grant: null,
    per_resource_rules: false,
    listing_filtered: false,
    outcome: { stage: 'admission', status: 403, reason: 'block-lan' },
  };

  test('sends the request, shows the server’s verdict and what the test does not check; Clear and a field change drop the answer', async () => {
    http.on('GET', '/_/api/whoami', json({ mode: 'bootstrap', user: null }));
    http.on('POST', '/_/api/admin/config/trace', json(ANSWER));
    const user = userEvent.setup();
    screenOf(<TraceView onSessionExpired={vi.fn()} />);
    await user.type(screen.getByRole('textbox', { name: 'Bucket' }), 'releases');
    await user.type(screen.getByRole('textbox', { name: 'Key' }), 'v1.zip');
    await user.type(screen.getByRole('textbox', { name: 'Client IP Address' }), '203.0.113.5');
    await user.click(screen.getByRole('button', { name: 'Test Request' }));
    const answer = screen.getByRole('status', { name: 'Test answer' });
    expect(await within(answer).findByText('Denied')).toBeInTheDocument();
    expect(answer).toHaveTextContent('The rule block-lan denies it');
    expect(within(answer).getByText('Answers 403')).toBeInTheDocument();
    expect(answer).toHaveTextContent('Decided by the request rules: block-lan');
    expect(answer).toHaveTextContent('For GET /releases/v1.zip from 203.0.113.5, not signed');
    expect(http.callsTo('POST', '/_/api/admin/config/trace')[0].body).toEqual({ method: 'GET', path: '/releases/v1.zip', source_ip: '203.0.113.5' });
    expect(screen.getByRole('heading', { name: 'Not Checked by This Test' })).toBeInTheDocument();
    // Bootstrap mode: no IAM user to choose, and no /users request.
    expect(within(screen.getByRole('combobox', { name: 'Sent as' })).getAllByRole('option').map((o) => o.textContent)).toEqual(['Without a signature', 'With a signature (no user chosen)']);
    expect(http.callsTo('GET', '/_/api/admin/users')).toHaveLength(0);
    await user.type(screen.getByRole('textbox', { name: 'Key' }), 'x');
    expect(within(answer).queryByText('Denied')).toBeNull();
    await user.click(screen.getByRole('button', { name: 'Test Request' }));
    expect(await within(answer).findByText('Denied')).toBeInTheDocument();
    await user.click(screen.getByRole('button', { name: 'Clear' }));
    expect(within(answer).queryByText('Denied')).toBeNull();
  });

  test('an answer that arrives after a change of the form is dropped', async () => {
    http.on('GET', '/_/api/whoami', json({ mode: 'bootstrap', user: null }));
    let release: (r: Response) => void = () => undefined;
    http.on('POST', '/_/api/admin/config/trace', () => new Promise<Response>((r) => (release = r)));
    const user = userEvent.setup();
    screenOf(<TraceView onSessionExpired={vi.fn()} />);
    await user.type(screen.getByRole('textbox', { name: 'Bucket' }), 'releases');
    await user.click(screen.getByRole('button', { name: 'Test Request' }));
    await waitFor(() => expect(http.callsTo('POST', '/_/api/admin/config/trace')).toHaveLength(1));
    await user.type(screen.getByRole('textbox', { name: 'Bucket' }), '2');
    await act(async () => release(json(ANSWER)));
    expect(within(screen.getByRole('status', { name: 'Test answer' })).queryByText('Denied')).toBeNull();
  });

  test('IAM mode: a chosen user goes as user_id, and the answer is the server’s IAM verdict with its rules', async () => {
    http.on('GET', '/_/api/whoami', json({ mode: 'iam', user: null }));
    http.on('GET', '/_/api/admin/users', json([{ id: 7, name: 'dana', access_key_id: 'AKDANA', enabled: true, created_at: '', permissions: [], group_ids: [] }]));
    http.on(
      'POST',
      '/_/api/admin/config/trace',
      json({
        ...ANSWER,
        resolved: { ...ANSWER.resolved, authenticated: true, source_ip: '198.51.100.9' },
        admission: { decision: 'continue' },
        outcome: { stage: 'policy', status: 403, reason: 'AccessDenied' },
        iam: { user: 'dana', allowed: false, stage: 'policy', reason: 'explicit_deny', action: 'read', list_scope: null, rules: [{ id: 1, effect: 'Deny', actions: ['read'], resources: ['releases/*'], conditions: null, source: { kind: 'own' } }] },
      }),
    );
    const user = userEvent.setup();
    screenOf(<TraceView onSessionExpired={vi.fn()} />);
    const sender = screen.getByRole('combobox', { name: 'Sent as' });
    await waitFor(() => expect(within(sender).getAllByRole('option').map((o) => o.textContent)).toContain('Signed by dana'));
    await user.selectOptions(sender, 'user:7');
    await user.type(screen.getByRole('textbox', { name: 'Bucket' }), 'releases');
    await user.click(screen.getByRole('button', { name: 'Test Request' }));
    const answer = screen.getByRole('status', { name: 'Test answer' });
    expect(await within(answer).findByText('Rules of dana')).toBeInTheDocument();
    expect(answer).toHaveTextContent('A deny rule matches; a deny wins over an allow');
    expect(answer).toHaveTextContent('Own rule');
    expect(http.callsTo('POST', '/_/api/admin/config/trace')[0].body).toEqual({ method: 'GET', path: '/releases', user_id: 7 });
  });

  test('status null is shown as unknown: reaches the operation, never a guessed status', async () => {
    http.on('GET', '/_/api/whoami', json({ mode: 'bootstrap', user: null }));
    http.on('POST', '/_/api/admin/config/trace', json({ ...ANSWER, admission: { decision: 'continue' }, outcome: { stage: 'operation', status: null, reason: 'GetObject' } }));
    const user = userEvent.setup();
    screenOf(<TraceView onSessionExpired={vi.fn()} />);
    await user.type(screen.getByRole('textbox', { name: 'Bucket' }), 'releases');
    await user.click(screen.getByRole('button', { name: 'Test Request' }));
    const answer = screen.getByRole('status', { name: 'Test answer' });
    expect(await within(answer).findByText('Reaches the operation')).toBeInTheDocument();
    expect(answer).not.toHaveTextContent(/Answers \d/);
  });

  test('a signature the trace cannot verify is said so; a signed sender sends an Authorization header, no `authenticated`', async () => {
    http.on('GET', '/_/api/whoami', json({ mode: 'bootstrap', user: null }));
    http.on('POST', '/_/api/admin/config/trace', json({ ...ANSWER, resolved: { ...ANSWER.resolved, authenticated: true }, admission: { decision: 'continue' }, outcome: { stage: 'signature', status: null, reason: 'the trace cannot verify a signature; give a user_id' } }));
    const user = userEvent.setup();
    screenOf(<TraceView onSessionExpired={vi.fn()} />);
    await user.selectOptions(screen.getByRole('combobox', { name: 'Sent as' }), 'signed');
    await user.type(screen.getByRole('textbox', { name: 'Bucket' }), 'releases');
    await user.click(screen.getByRole('button', { name: 'Test Request' }));
    expect(await within(screen.getByRole('status', { name: 'Test answer' })).findByText('The test cannot verify a signature')).toBeInTheDocument();
    const body = http.callsTo('POST', '/_/api/admin/config/trace')[0].body as Record<string, unknown>;
    expect(body).not.toHaveProperty('authenticated');
    expect(body.headers).toEqual({ authorization: expect.stringMatching(/^AWS4-HMAC-SHA256 Credential=/) });
  });

  test('a POST to a bucket with a Form Key sends form_key and a multipart content type', async () => {
    http.on('GET', '/_/api/whoami', json({ mode: 'bootstrap', user: null }));
    http.on('POST', '/_/api/admin/config/trace', json({ ...ANSWER, admission: { decision: 'continue' }, outcome: { stage: 'operation', status: null, reason: 'PostObject' } }));
    const user = userEvent.setup();
    screenOf(<TraceView onSessionExpired={vi.fn()} />);
    await user.selectOptions(screen.getByRole('combobox', { name: 'Method' }), 'POST');
    await user.type(screen.getByRole('textbox', { name: 'Bucket' }), 'releases');
    await user.type(screen.getByRole('textbox', { name: 'Form Key' }), 'up/k.txt');
    await user.click(screen.getByRole('button', { name: 'Test Request' }));
    await within(screen.getByRole('status', { name: 'Test answer' })).findByText('Reaches the operation');
    expect(http.callsTo('POST', '/_/api/admin/config/trace')[0].body).toEqual({ method: 'POST', path: '/releases', form_key: 'up/k.txt', headers: { 'content-type': expect.stringMatching(/^multipart\/form-data/), 'content-length': expect.stringMatching(/^[1-9]/) } });
  });

  test('a Form Key with the server-refused ${filename} token shows the server text at the field, not under No Answer', async () => {
    http.on('GET', '/_/api/whoami', json({ mode: 'bootstrap', user: null }));
    const text = 'form_key contains ${filename}: give the final object key, with the file name filled in';
    http.on('POST', '/_/api/admin/config/trace', json({ error: text }, 400));
    const user = userEvent.setup();
    screenOf(<TraceView onSessionExpired={vi.fn()} />);
    await user.selectOptions(screen.getByRole('combobox', { name: 'Method' }), 'POST');
    await user.type(screen.getByRole('textbox', { name: 'Bucket' }), 'releases');
    await user.click(screen.getByRole('textbox', { name: 'Form Key' }));
    await user.paste('up/${filename}');
    await user.click(screen.getByRole('button', { name: 'Test Request' }));
    expect(await screen.findByText(text)).toBeInTheDocument();
    expect(screen.getByRole('textbox', { name: 'Form Key' })).toBeInvalid();
    expect(screen.queryByRole('heading', { name: 'No Answer' })).toBeNull();
    expect(http.callsTo('POST', '/_/api/admin/config/trace')[0].body).toMatchObject({ form_key: 'up/${filename}' });
    await user.type(screen.getByRole('textbox', { name: 'Form Key' }), 'x');
    expect(screen.queryByText(text)).toBeNull();
  });

  test('a refused test says why; a bad address keeps the button off', async () => {
    http.on('GET', '/_/api/whoami', json({ mode: 'bootstrap', user: null }));
    http.on('POST', '/_/api/admin/config/trace', json({ error: 'the IAM database is not confirmed yet' }, 503));
    const user = userEvent.setup();
    screenOf(<TraceView onSessionExpired={vi.fn()} />);
    await user.type(screen.getByRole('textbox', { name: 'Client IP Address' }), '999.1.1.1');
    expect(screen.getByRole('button', { name: 'Test Request' })).toBeDisabled();
    expect(screen.getByText(/Enter an IPv4 or IPv6 address/)).toBeInTheDocument();
    await user.clear(screen.getByRole('textbox', { name: 'Client IP Address' }));
    await user.click(screen.getByRole('button', { name: 'Test Request' }));
    expect(await screen.findByRole('heading', { name: 'No Answer' })).toBeInTheDocument();
  });
});

class FakeEventSource {
  static readonly CLOSED = 2;
  static all: FakeEventSource[] = [];
  readyState = 0;
  closed = false;
  onopen: (() => void) | null = null;
  onerror: ((e: Event) => void) | null = null;
  private listeners: Record<string, Array<(e: { data: string }) => void>> = {};
  constructor(readonly url: string) {
    FakeEventSource.all.push(this);
  }
  addEventListener(type: string, f: (e: { data: string }) => void) {
    (this.listeners[type] ??= []).push(f);
  }
  close() {
    this.closed = true;
    this.readyState = 2;
  }
  open() {
    this.readyState = 1;
    this.onopen?.();
  }
  emit(type: string, data: unknown) {
    for (const f of this.listeners[type] ?? []) f({ data: typeof data === 'string' ? data : JSON.stringify(data) });
  }
  fail(closed: boolean) {
    this.readyState = closed ? 2 : 0;
    this.onerror?.(new Event('error'));
  }
  /** A named `error` event of the server: the browser calls onerror with a MessageEvent, and the stream stays open. */
  serverError(data: string) {
    this.onerror?.(new MessageEvent('error', { data }));
  }
}
const live = () => FakeEventSource.all.filter((e) => !e.closed);

describe('System Logs', () => {
  let hidden = false;
  beforeEach(() => {
    FakeEventSource.all = [];
    vi.stubGlobal('EventSource', FakeEventSource);
    hidden = false;
    Object.defineProperty(document, 'hidden', { configurable: true, get: () => hidden });
  });
  afterEach(() => {
    vi.unstubAllGlobals();
  });
  let streamSeq = 1000;
  const entry = (message: string, fields: Record<string, unknown> = {}, seq = ++streamSeq) => ({ seq, ts: '2026-12-14T10:00:00.000001Z', level: 'WARN', target: 'deltaglider_proxy::api::auth', message, fields });
  // A backlog, newest first: the first message has the highest seq.
  const backlog = (...messages: string[]) => ({ entries: messages.map((m, i) => entry(m, {}, 100 - i)), limit: 2000, truncated: false, last_seq: 100, boot_id: 'boot-a' });
  const setHidden = (h: boolean) =>
    act(() => {
      hidden = h;
      document.dispatchEvent(new Event('visibilitychange'));
    });
  const messages = () => within(screen.getByRole('list', { name: 'Log lines' })).getAllByRole('listitem').map((li) => li.querySelector('.next-log__message bdi')?.textContent);
  const openFollow = async (user: ReturnType<typeof userEvent.setup>) => {
    await user.click(screen.getByRole('switch', { name: /^Follow/ }));
    await waitFor(() => expect(live()).toHaveLength(1));
    act(() => live()[0].open());
  };

  test('lines render as text, newest first; nothing goes to storage', async () => {
    const setItem = vi.spyOn(Storage.prototype, 'setItem');
    http.on('GET', '/_/api/admin/logs', json({ ...backlog('<img src=x onerror="alert(1)">', 'older'), entries: [entry('<img src=x onerror="alert(1)">', { key: 'AKSECRET' }, 100), entry('older', {}, 99)] }));
    screenOf(<LogsView onSessionExpired={vi.fn()} />);
    const list = await screen.findByRole('list', { name: 'Log lines' });
    const items = within(list).getAllByRole('listitem');
    expect(items[0]).toHaveTextContent('<img src=x onerror="alert(1)">');
    expect(list.querySelector('img')).toBeNull();
    expect(items[0]).toHaveTextContent('key=AKSECRET');
    expect(items[1]).toHaveTextContent('older');
    expect(screen.getByText('2 lines, newest first')).toBeInTheDocument();
    expect(http.callsTo('GET', '/_/api/admin/logs')[0].path).toContain('limit=2000');
    expect(setItem).not.toHaveBeenCalled();
    setItem.mockRestore();
  });

  // R19-10: hundreds of lines are one tab stop; the arrow keys move between them.
  test('the log list is one tab stop and the arrow keys move between the lines', async () => {
    http.on('GET', '/_/api/admin/logs', json({ ...backlog('l1', 'l2', 'l3', 'l4'), entries: [4, 3, 2, 1].map((n) => entry(`line ${n}`, {}, 100 + n)) }));
    const user = userEvent.setup();
    screenOf(<LogsView onSessionExpired={vi.fn()} />);
    const list = await screen.findByRole('list', { name: 'Log lines' });
    const summaries = [...list.querySelectorAll('summary')] as HTMLElement[];
    expect(summaries.map((x) => x.tabIndex)).toEqual([0, -1, -1, -1]);
    summaries[0].focus();
    await user.keyboard('{ArrowDown}{ArrowDown}');
    expect(summaries[2]).toHaveFocus();
    expect(summaries.map((x) => x.tabIndex)).toEqual([-1, -1, 0, -1]);
    await user.keyboard('{End}');
    expect(summaries[3]).toHaveFocus();
    await user.keyboard('{Home}');
    expect(summaries[0]).toHaveFocus();
    await user.keyboard('{ArrowUp}');
    expect(summaries[0]).toHaveFocus();
    // Enter and Space open the focused line natively (jsdom has no summary activation: the browser spec checks it).
    await user.keyboard('{ArrowDown}');
    expect(summaries[1]).toHaveFocus();
    // Tab leaves the list: no other line takes it.
    await user.tab();
    expect(list.contains(document.activeElement)).toBe(false);
  });

  test('a backlog the proxy cut says that older matching lines exist', async () => {
    http.on('GET', '/_/api/admin/logs', json({ ...backlog('a'), truncated: true }));
    screenOf(<LogsView onSessionExpired={vi.fn()} />);
    expect(await screen.findByText(/The proxy holds older lines that match/)).toBeInTheDocument();
  });

  test('Follow: the backlog loads first, the stream starts after its last_seq; lines go on top; a gap says which lines were not sent; a hidden tab closes it; return opens one again; unmount closes it', async () => {
    http.on('GET', '/_/api/admin/logs', json(backlog('from backlog')));
    const user = userEvent.setup();
    const view = screenOf(<LogsView onSessionExpired={vi.fn()} />);
    await screen.findAllByText('from backlog');
    expect(FakeEventSource.all).toHaveLength(0);
    await user.click(screen.getByRole('switch', { name: /^Follow/ }));
    await waitFor(() => expect(live()).toHaveLength(1));
    expect(live()[0].url).toContain('after=100');
    expect(http.callsTo('GET', '/_/api/admin/logs')).toHaveLength(2);
    act(() => live()[0].open());
    act(() => live()[0].emit('log', entry('from stream', {}, 101)));
    await waitFor(() => expect(messages()[0]).toBe('from stream'));
    act(() => live()[0].emit('gap', { from_seq: 102, to_seq: 110 }));
    expect(await screen.findByText(/Lines seq 102–110 were not sent/)).toBeInTheDocument();
    expect(screen.queryByText(/skipped up to/)).toBeNull();
    await setHidden(true);
    expect(live()).toHaveLength(0);
    await setHidden(false);
    await waitFor(() => expect(live()).toHaveLength(1));
    expect(FakeEventSource.all).toHaveLength(2);
    view.unmount();
    expect(live()).toHaveLength(0);
  });

  test('a hello of another process drops the old lines and the old after, says the proxy restarted, and starts a new stream from the new backlog', async () => {
    let calls = 0;
    // The proxy restarted: its new ring holds seq 1..3, lower than the 100 the page knows.
    http.on('GET', '/_/api/admin/logs', () => json(++calls <= 2 ? backlog('old 100') : { entries: [entry('new 3', {}, 3), entry('new 2', {}, 2)], limit: 2000, truncated: false, last_seq: 3, boot_id: 'boot-b' }));
    const user = userEvent.setup();
    screenOf(<LogsView onSessionExpired={vi.fn()} />);
    await screen.findAllByText('old 100');
    await openFollow(user);
    expect(live()[0].url).toContain('after=100');
    act(() => live()[0].emit('hello', { boot_id: 'boot-a', last_seq: 100 }));
    expect(screen.queryByText(/The proxy restarted/)).toBeNull();
    act(() => live()[0].emit('hello', { boot_id: 'boot-b', last_seq: 3 }));
    expect(await screen.findByText(/The proxy restarted/)).toBeInTheDocument();
    await waitFor(() => expect(messages()).toEqual(['new 3', 'new 2']));
    await waitFor(() => expect(live()).toHaveLength(1));
    expect(live()[0].url).toContain('after=3');
    expect(live()[0].url).not.toContain('after=100');
    act(() => live()[0].open());
    act(() => live()[0].emit('log', entry('new 4', {}, 4)));
    await waitFor(() => expect(messages()).toEqual(['new 4', 'new 3', 'new 2']));
  });

  test('a stream the proxy closes turns Follow off and says why; a broken one says the browser connects again', async () => {
    http.on('GET', '/_/api/admin/logs', json(backlog('x')));
    const user = userEvent.setup();
    screenOf(<LogsView onSessionExpired={vi.fn()} />);
    await screen.findAllByText('x');
    const follow = screen.getByRole('switch', { name: /^Follow/ });
    await openFollow(user);
    act(() => live()[0].fail(false));
    expect(screen.getByText(/The live stream broke\. The browser connects again/)).toBeInTheDocument();
    act(() => live()[0].fail(true));
    expect(screen.getByText(/The proxy closed the live stream\. Follow is off/)).toBeInTheDocument();
    expect(follow).not.toBeChecked();
    expect(live()).toHaveLength(0);
  });

  test('a closed stream loads the log again, so an ended session goes to sign-in', async () => {
    let calls = 0;
    http.on('GET', '/_/api/admin/logs', () => (++calls <= 2 ? json(backlog('x')) : json({ error: 'unauthorized' }, 401)));
    const expired = vi.fn();
    const user = userEvent.setup();
    screenOf(<LogsView onSessionExpired={expired} />);
    await screen.findAllByText('x');
    await openFollow(user);
    act(() => live()[0].fail(true));
    await waitFor(() => expired.mock.calls.length > 0 || Promise.reject(new Error('no sign-out yet')));
    expect(expired).toHaveBeenCalled();
  });

  test('a named error event of a live stream is a line the proxy could not send, not a broken stream', async () => {
    http.on('GET', '/_/api/admin/logs', json(backlog('x')));
    const user = userEvent.setup();
    screenOf(<LogsView onSessionExpired={vi.fn()} />);
    await screen.findAllByText('x');
    await openFollow(user);
    act(() => live()[0].serverError('serialise log: key must be a string'));
    expect(await screen.findByText('The proxy could not send 1 line of the live stream')).toBeInTheDocument();
    expect(screen.queryByText(/The live stream broke/)).toBeNull();
    expect(live()).toHaveLength(1);
  });

  test('a browser reconnect replays lines: a line seen twice shows once, in seq order', async () => {
    http.on('GET', '/_/api/admin/logs', json(backlog('m2', 'm1')));
    const user = userEvent.setup();
    screenOf(<LogsView onSessionExpired={vi.fn()} />);
    await screen.findAllByText('m2');
    await openFollow(user);
    act(() => {
      live()[0].emit('log', entry('m3', {}, 101));
      live()[0].emit('log', entry('m4', {}, 102));
    });
    await waitFor(() => expect(messages().slice(0, 2)).toEqual(['m4', 'm3']));
    act(() => {
      live()[0].emit('log', entry('m3', {}, 101));
      live()[0].emit('log', entry('m4', {}, 102));
      live()[0].emit('log', entry('m5', {}, 103));
    });
    await waitFor(() => expect(messages()).toEqual(['m5', 'm4', 'm3', 'm2', 'm1']));
  });

  test('a stream line that waits for its frame while a refresh lands shows once', async () => {
    let calls = 0;
    let land: (r: Response) => void = () => {};
    http.on('GET', '/_/api/admin/logs', () => (++calls < 3 ? json(backlog('K')) : new Promise<Response>((r) => (land = r))));
    const frames: FrameRequestCallback[] = [];
    vi.stubGlobal('requestAnimationFrame', (f: FrameRequestCallback) => frames.push(f));
    vi.stubGlobal('cancelAnimationFrame', () => {});
    const user = userEvent.setup();
    screenOf(<LogsView onSessionExpired={vi.fn()} />);
    await screen.findAllByText('K');
    await openFollow(user);
    act(() => live()[0].emit('log', entry('L', {}, 101)));
    await user.click(screen.getByRole('button', { name: /Refresh/ }));
    await waitFor(() => expect(calls).toBe(3));
    await act(async () => land(json({ entries: [entry('L', {}, 101), entry('K', {}, 100)], limit: 2000, truncated: false, last_seq: 101, boot_id: 'boot-a' })));
    act(() => {
      for (const f of frames.splice(0)) f(0);
    });
    await waitFor(() => expect(messages()).toEqual(['L', 'K']));
  });

  test('a new line equal to an older one does not remount the older row', async () => {
    http.on('GET', '/_/api/admin/logs', json(backlog('same')));
    const user = userEvent.setup();
    screenOf(<LogsView onSessionExpired={vi.fn()} />);
    await screen.findAllByText('same');
    const items = () => within(screen.getByRole('list', { name: 'Log lines' })).getAllByRole('listitem');
    const older = items()[0];
    await openFollow(user);
    act(() => live()[0].emit('log', entry('same', {}, 101)));
    await waitFor(() => expect(items()).toHaveLength(2));
    expect(items()[1]).toBe(older);
  });

  test('lines of one burst render in one batch', async () => {
    http.on('GET', '/_/api/admin/logs', json(backlog('x')));
    const user = userEvent.setup();
    screenOf(<LogsView onSessionExpired={vi.fn()} />);
    await screen.findAllByText('x');
    await openFollow(user);
    const raf = vi.spyOn(window, 'requestAnimationFrame');
    act(() => {
      for (let i = 0; i < 30; i += 1) live()[0].emit('log', entry(`burst ${i}`, {}, 200 + i));
    });
    expect(raf).toHaveBeenCalledTimes(1);
    expect(await screen.findAllByText('burst 29')).not.toHaveLength(0);
    raf.mockRestore();
  });

  test('the stream note is a live region that is there before it speaks; a field cannot reorder the line', async () => {
    http.on('GET', '/_/api/admin/logs', json({ ...backlog('x'), entries: [entry('msg \u202Eevil', { key: 'a\u202Eb' }, 100)] }));
    const view = screenOf(<LogsView onSessionExpired={vi.fn()} />);
    const list = await screen.findByRole('list', { name: 'Log lines' });
    const region = view.container.querySelector('[role="status"][aria-label="Live stream"]');
    expect(region).not.toBeNull();
    expect(region).toHaveTextContent('');
    const bdis = [...within(list).getAllByRole('listitem')[0].querySelectorAll('bdi')].map((b) => b.textContent);
    expect(bdis).toContain('msg \u202Eevil');
    expect(bdis).toContain('key=a\u202Eb');
  });

  test('the filters go to the proxy; a filter with no match says what it asked for', async () => {
    http.on('GET', '/_/api/admin/logs', (req) => json(req.path.includes('q=') ? { ...backlog(), entries: [] } : backlog('x')));
    const user = userEvent.setup();
    screenOf(<LogsView onSessionExpired={vi.fn()} />);
    await screen.findAllByText('x');
    await user.selectOptions(screen.getByRole('combobox', { name: 'Level' }), 'warn');
    await user.type(screen.getByRole('textbox', { name: 'Search' }), 'AKIA');
    expect(await screen.findByText('No Lines Match')).toBeInTheDocument();
    const calls = http.callsTo('GET', '/_/api/admin/logs');
    const last = calls[calls.length - 1]?.path ?? '';
    expect(last).toContain('level=warn');
    expect(last).toContain('q=AKIA');
    await user.click(screen.getByRole('button', { name: 'Clear Filters' }));
    expect((await screen.findAllByText('x')).length).toBeGreaterThan(0);
  });
});
