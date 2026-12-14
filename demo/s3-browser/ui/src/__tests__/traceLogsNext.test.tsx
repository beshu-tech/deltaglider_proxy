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
    expect(answer).toHaveTextContent('The rule block-lan denies it: 403 AccessDenied, before the signature check');
    expect(answer).toHaveTextContent('For GET /releases/v1.zip from 203.0.113.5, not signed');
    expect(http.callsTo('POST', '/_/api/admin/config/trace')[0].body).toEqual({ method: 'GET', path: '/releases/v1.zip', authenticated: false, source_ip: '203.0.113.5' });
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
    expect(http.callsTo('POST', '/_/api/admin/config/trace')[0].body).toEqual({ method: 'GET', path: '/releases', authenticated: true, user_id: 7 });
  });

  test('IAM mode, a signed request an allow rule admits: no IAM verdict and no deciding rules on the page or in the copy', async () => {
    http.on('GET', '/_/api/whoami', json({ mode: 'iam', user: null }));
    http.on('GET', '/_/api/admin/users', json([{ id: 7, name: 'dana', access_key_id: 'AKDANA', enabled: true, created_at: '', permissions: [], group_ids: [] }]));
    http.on(
      'POST',
      '/_/api/admin/config/trace',
      json({
        ...ANSWER,
        resolved: { ...ANSWER.resolved, authenticated: true },
        admission: { decision: 'allow-anonymous', matched: 'pub-signed' },
        anonymous_grant: { action: 'read', bucket: 'releases', key: 'v1.zip' },
        iam: { user: 'dana', allowed: false, stage: 'policy', reason: 'no_allow', action: 'read', list_scope: null, rules: [{ id: 1, effect: 'Deny', actions: ['read'], resources: ['releases/*'], conditions: null, source: { kind: 'own' } }] },
      }),
    );
    const user = userEvent.setup();
    vi.stubGlobal('isSecureContext', true);
    screenOf(<TraceView onSessionExpired={vi.fn()} />);
    const sender = screen.getByRole('combobox', { name: 'Sent as' });
    await waitFor(() => expect(within(sender).getAllByRole('option').map((o) => o.textContent)).toContain('Signed by dana'));
    await user.selectOptions(sender, 'user:7');
    await user.type(screen.getByRole('textbox', { name: 'Bucket' }), 'releases');
    await user.type(screen.getByRole('textbox', { name: 'Key' }), 'v1.zip');
    await user.click(screen.getByRole('button', { name: 'Test Request' }));
    const answer = screen.getByRole('status', { name: 'Test answer' });
    expect(await within(answer).findByText('Admitted as the anonymous user')).toBeInTheDocument();
    expect(answer).toHaveTextContent('the signer’s own rules do not apply');
    expect(answer).not.toHaveTextContent('Own rule');
    expect(answer).not.toHaveTextContent('Rules of dana');
    await user.click(screen.getByRole('button', { name: 'Copy Answer' }));
    await waitFor(async () => expect(JSON.parse(await navigator.clipboard.readText())).toMatchObject({ admission: { decision: 'allow-anonymous' } }));
    expect(JSON.parse(await navigator.clipboard.readText())).not.toHaveProperty('iam');
  });

  test('IAM mode, OPTIONS signed by a user: answered before the rules, no IAM verdict on the page or in the copy', async () => {
    http.on('GET', '/_/api/whoami', json({ mode: 'iam', user: null }));
    http.on('GET', '/_/api/admin/users', json([{ id: 7, name: 'dana', access_key_id: 'AKDANA', enabled: true, created_at: '', permissions: [], group_ids: [] }]));
    http.on(
      'POST',
      '/_/api/admin/config/trace',
      json({
        ...ANSWER,
        resolved: { ...ANSWER.resolved, method: 'OPTIONS', authenticated: true },
        admission: { decision: 'continue' },
        iam: { user: 'dana', allowed: true, stage: 'policy', reason: 'allow_matched', action: 'read', list_scope: null, rules: [{ id: 1, effect: 'Allow', actions: ['read'], resources: ['releases/*'], conditions: null, source: { kind: 'own' } }] },
      }),
    );
    const user = userEvent.setup();
    vi.stubGlobal('isSecureContext', true);
    screenOf(<TraceView onSessionExpired={vi.fn()} />);
    const sender = screen.getByRole('combobox', { name: 'Sent as' });
    await waitFor(() => expect(within(sender).getAllByRole('option').map((o) => o.textContent)).toContain('Signed by dana'));
    await user.selectOptions(sender, 'user:7');
    await user.selectOptions(screen.getByRole('combobox', { name: 'Method' }), 'OPTIONS');
    await user.type(screen.getByRole('textbox', { name: 'Bucket' }), 'releases');
    await user.click(screen.getByRole('button', { name: 'Test Request' }));
    const answer = screen.getByRole('status', { name: 'Test answer' });
    expect(await within(answer).findByText('Answered before the rules')).toBeInTheDocument();
    expect(answer).not.toHaveTextContent('Own rule');
    expect(answer).not.toHaveTextContent('Rules of dana');
    await user.click(screen.getByRole('button', { name: 'Copy Answer' }));
    await waitFor(async () => expect(JSON.parse(await navigator.clipboard.readText())).toMatchObject({ admission: { decision: 'continue' } }));
    expect(JSON.parse(await navigator.clipboard.readText())).not.toHaveProperty('iam');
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
  const entry = (message: string, extra: Record<string, unknown> = {}) => ({ ts: '2026-12-14T10:00:00.000001Z', level: 'WARN', target: 'deltaglider_proxy::api::auth', message, fields: extra });
  const setHidden = (h: boolean) =>
    act(() => {
      hidden = h;
      document.dispatchEvent(new Event('visibilitychange'));
    });

  test('lines render as text, newest first; nothing goes to storage', async () => {
    const setItem = vi.spyOn(Storage.prototype, 'setItem');
    http.on('GET', '/_/api/admin/logs', json({ entries: [entry('<img src=x onerror="alert(1)">', { key: 'AKSECRET' }), entry('older')], limit: 2000 }));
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

  test('Follow: one stream; its opening loads the backlog; lines go on top; a hidden tab closes it; return opens one again; unmount closes it', async () => {
    http.on('GET', '/_/api/admin/logs', json({ entries: [entry('from backlog')], limit: 2000 }));
    const user = userEvent.setup();
    const view = screenOf(<LogsView onSessionExpired={vi.fn()} />);
    await screen.findAllByText('from backlog');
    expect(FakeEventSource.all).toHaveLength(0);
    await user.click(screen.getByRole('switch', { name: /^Follow/ }));
    expect(live()).toHaveLength(1);
    expect(screen.getByText('Connecting to the live stream…')).toBeInTheDocument();
    act(() => live()[0].open());
    await waitFor(() => expect(http.callsTo('GET', '/_/api/admin/logs')).toHaveLength(2));
    act(() => live()[0].emit('log', entry('from stream')));
    const items = () => within(screen.getByRole('list', { name: 'Log lines' })).getAllByRole('listitem');
    await waitFor(() => expect(items()[0]).toHaveTextContent('from stream'));
    act(() => live()[0].emit('lagged', 'dropped 7 log line(s) — consumer fell behind'));
    expect(await screen.findByText(/The proxy skipped up to 7 lines of the live stream/)).toBeInTheDocument();
    await setHidden(true);
    expect(live()).toHaveLength(0);
    await setHidden(false);
    expect(live()).toHaveLength(1);
    expect(FakeEventSource.all).toHaveLength(2);
    view.unmount();
    expect(live()).toHaveLength(0);
  });

  test('a stream the proxy closes turns Follow off and says why; a broken one says the browser connects again', async () => {
    http.on('GET', '/_/api/admin/logs', json({ entries: [entry('x')], limit: 2000 }));
    const user = userEvent.setup();
    screenOf(<LogsView onSessionExpired={vi.fn()} />);
    await screen.findAllByText('x');
    const follow = screen.getByRole('switch', { name: /^Follow/ });
    await user.click(follow);
    act(() => live()[0].fail(false));
    expect(screen.getByText(/The live stream broke\. The browser connects again/)).toBeInTheDocument();
    act(() => live()[0].fail(true));
    expect(screen.getByText(/The proxy closed the live stream\. Follow is off/)).toBeInTheDocument();
    expect(follow).not.toBeChecked();
    expect(live()).toHaveLength(0);
  });

  test('a closed stream loads the log again, so an ended session goes to sign-in', async () => {
    let calls = 0;
    http.on('GET', '/_/api/admin/logs', () => (++calls === 1 ? json({ entries: [entry('x')], limit: 2000 }) : json({ error: 'unauthorized' }, 401)));
    const expired = vi.fn();
    const user = userEvent.setup();
    screenOf(<LogsView onSessionExpired={expired} />);
    await screen.findAllByText('x');
    await user.click(screen.getByRole('switch', { name: /^Follow/ }));
    act(() => live()[0].fail(true));
    await waitFor(() => expect(expired).toHaveBeenCalled());
  });

  test('a named error event of a live stream is a line the proxy could not send, not a broken stream', async () => {
    http.on('GET', '/_/api/admin/logs', json({ entries: [entry('x')], limit: 2000 }));
    const user = userEvent.setup();
    screenOf(<LogsView onSessionExpired={vi.fn()} />);
    await screen.findAllByText('x');
    await user.click(screen.getByRole('switch', { name: /^Follow/ }));
    act(() => live()[0].open());
    act(() => live()[0].serverError('serialise log: key must be a string'));
    expect(await screen.findByText('The proxy could not send 1 line of the live stream')).toBeInTheDocument();
    expect(screen.queryByText(/The live stream broke/)).toBeNull();
    expect(live()).toHaveLength(1);
  });

  test('back from a hidden tab: lines from before the new backlog do not sit on top of it', async () => {
    let calls = 0;
    http.on('GET', '/_/api/admin/logs', () => json({ entries: ++calls < 3 ? [entry('m2'), entry('m1')] : [entry('m50'), entry('m49')], limit: 2000 }));
    const user = userEvent.setup();
    screenOf(<LogsView onSessionExpired={vi.fn()} />);
    await screen.findAllByText('m2');
    await user.click(screen.getByRole('switch', { name: /^Follow/ }));
    act(() => live()[0].open());
    await waitFor(() => expect(calls).toBe(2));
    act(() => {
      live()[0].emit('log', entry('m3'));
      live()[0].emit('log', entry('m4'));
    });
    const messages = () => within(screen.getByRole('list', { name: 'Log lines' })).getAllByRole('listitem').map((li) => li.querySelector('.next-log__message bdi')?.textContent);
    await waitFor(() => expect(messages().slice(0, 2)).toEqual(['m4', 'm3']));
    await setHidden(true);
    await setHidden(false);
    act(() => live()[0].open());
    await waitFor(() => expect(messages()).toEqual(['m50', 'm49']));
  });

  test('a stream line that waits for its frame while the backlog lands shows once', async () => {
    let calls = 0;
    let land: (r: Response) => void = () => {};
    http.on('GET', '/_/api/admin/logs', () => (++calls < 2 ? json({ entries: [entry('K')], limit: 2000 }) : new Promise<Response>((r) => (land = r))));
    const frames: FrameRequestCallback[] = [];
    vi.stubGlobal('requestAnimationFrame', (f: FrameRequestCallback) => frames.push(f));
    vi.stubGlobal('cancelAnimationFrame', () => {});
    const user = userEvent.setup();
    screenOf(<LogsView onSessionExpired={vi.fn()} />);
    await screen.findAllByText('K');
    await user.click(screen.getByRole('switch', { name: /^Follow/ }));
    act(() => live()[0].open());
    await waitFor(() => expect(calls).toBe(2));
    act(() => live()[0].emit('log', entry('L')));
    await act(async () => land(json({ entries: [entry('L'), entry('K')], limit: 2000 })));
    act(() => {
      for (const f of frames.splice(0)) f(0);
    });
    const messages = () => within(screen.getByRole('list', { name: 'Log lines' })).getAllByRole('listitem').map((li) => li.querySelector('.next-log__message bdi')?.textContent);
    await waitFor(() => expect(messages()).toEqual(['L', 'K']));
  });

  test('a new line equal to an older one does not remount the older row', async () => {
    http.on('GET', '/_/api/admin/logs', json({ entries: [entry('same')], limit: 2000 }));
    const user = userEvent.setup();
    screenOf(<LogsView onSessionExpired={vi.fn()} />);
    await screen.findAllByText('same');
    const items = () => within(screen.getByRole('list', { name: 'Log lines' })).getAllByRole('listitem');
    const older = items()[0];
    await user.click(screen.getByRole('switch', { name: /^Follow/ }));
    act(() => live()[0].emit('log', entry('same')));
    await waitFor(() => expect(items()).toHaveLength(2));
    expect(items()[1]).toBe(older);
  });

  test('lines of one burst render in one batch', async () => {
    http.on('GET', '/_/api/admin/logs', json({ entries: [entry('x')], limit: 2000 }));
    const user = userEvent.setup();
    screenOf(<LogsView onSessionExpired={vi.fn()} />);
    await screen.findAllByText('x');
    await user.click(screen.getByRole('switch', { name: /^Follow/ }));
    act(() => live()[0].open());
    const raf = vi.spyOn(window, 'requestAnimationFrame');
    act(() => {
      for (let i = 0; i < 30; i += 1) live()[0].emit('log', entry(`burst ${i}`));
    });
    expect(raf).toHaveBeenCalledTimes(1);
    expect(await screen.findAllByText('burst 29')).not.toHaveLength(0);
    raf.mockRestore();
  });

  test('the stream note is a live region that is there before it speaks; a field cannot reorder the line', async () => {
    http.on('GET', '/_/api/admin/logs', json({ entries: [entry('msg \u202Eevil', { key: 'a\u202Eb' })], limit: 2000 }));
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
    http.on('GET', '/_/api/admin/logs', (req) => json({ entries: req.path.includes('q=') ? [] : [entry('x')], limit: 2000 }));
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
