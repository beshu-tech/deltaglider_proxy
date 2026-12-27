import { screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import type { ReactElement } from 'react';
import { RouterProvider } from 'react-aria-components';
import { beforeEach, describe, expect, test, vi } from 'vitest';
import { ToastProvider } from '../kit/Toast';
import { AuditLogList } from '../next/AuditLogPage';
import { EventLogList } from '../next/EventLogPage';
import { SessionsList } from '../next/SessionsPage';
import { gone, json, mockFetch } from '../test/fetchMock';
import { renderWithQuery } from '../test/render';

let http: ReturnType<typeof mockFetch>;
const navigate = vi.fn();

beforeEach(() => {
  http = mockFetch();
  navigate.mockReset();
  http.on('GET', '/_/api/admin/config', json({ iam_mode: 'gui', env_overrides: [], config_sync_bucket: null }));
  http.on('GET', '/_/api/admin/users', json([{ id: 2, name: 'bob', access_key_id: 'AKBOB' }]));
});

const screenOf = (ui: ReactElement) =>
  renderWithQuery(
    <RouterProvider navigate={navigate}>
      <ToastProvider>{ui}</ToastProvider>
    </RouterProvider>,
  );

describe('Sessions', () => {
  const MINE = { id: 'mine000000', ip: '10.0.0.1', age_secs: 30, admin_gui: true, auth: 'iam', identity: 'AKADMIN', current: true };
  const BOB = { id: 'bob0000000', ip: '10.0.0.7', age_secs: 3600, admin_gui: false, auth: 'iam', identity: 'AKBOB', current: false };
  const page = (search = '') => <SessionsList search={search} navigate={navigate} onSessionExpired={vi.fn()} />;

  test('a session shows the user name, not the access key id', async () => {
    http.on('GET', '/_/api/admin/sessions', json({ sessions: [BOB, MINE] }));
    screenOf(page());
    expect(await screen.findByText('bob')).toBeInTheDocument();
    expect(screen.queryByText('AKBOB')).toBeNull();
    expect(screen.getByText('AKADMIN')).toBeInTheDocument();
  });

  test('one row per session, newest first; this browser has no Sign Out; the filter and the sort go to the URL', async () => {
    http.on('GET', '/_/api/admin/sessions', json({ sessions: [BOB, MINE] }));
    const user = userEvent.setup();
    screenOf(page());
    const table = await screen.findByRole('table', { name: 'Sessions' });
    const rows = within(table).getAllByRole('row').slice(1);
    expect(rows.map((r) => within(r).getAllByRole('cell')[0].textContent)).toEqual(['AKADMINIAM user', 'bobIAM user']);
    expect(rows[0]).toHaveTextContent('This browser');
    expect(within(rows[0]).queryByRole('button')).toBeNull();
    expect(within(rows[1]).getByRole('button', { name: 'Sign Out… Session bob000' })).toBeInTheDocument();
    expect(screen.getByText('2 live sessions')).toBeInTheDocument();
    await user.type(screen.getByRole('searchbox', { name: 'Filter sessions' }), 'b');
    expect(navigate).toHaveBeenLastCalledWith('/_/admin/access/sessions?ui=next&q=b', { replace: true });
    await user.click(within(table).getByRole('button', { name: 'Who' }));
    expect(navigate).toHaveBeenLastCalledWith('/_/admin/access/sessions?ui=next&sort=who-asc', { replace: true });
  });

  test('Sign Out asks first and names the session; the list reloads; a refusal stays in the dialog', async () => {
    http.on('GET', '/_/api/admin/sessions', json({ sessions: [BOB, MINE] }));
    http.on('DELETE', '/_/api/admin/sessions/bob0000000', json({ error: 'nope' }, 403));
    const user = userEvent.setup();
    screenOf(page());
    await user.click(await screen.findByRole('button', { name: 'Sign Out… Session bob000' }));
    const ask = screen.getByRole('alertdialog', { name: 'Sign Out This Session?' });
    expect(ask).toHaveTextContent(/bob, signed in 1h ago \([A-Z][a-z]{2} \d{1,2}, \d{4}, .+ [AP]M .+\) from 10\.0\.0\.7\. Its browser goes back to the sign-in screen at its next request/);
    await user.click(within(ask).getByRole('button', { name: 'Sign Out' }));
    expect(await within(ask).findByText(/nope|permission/i)).toBeInTheDocument();
    http.on('DELETE', '/_/api/admin/sessions/bob0000000', () => new Response(null, { status: 204 }));
    http.on('GET', '/_/api/admin/sessions', json({ sessions: [MINE] }));
    await user.click(within(ask).getByRole('button', { name: 'Sign Out' }));
    expect(await screen.findByText('Session of bob signed out')).toBeInTheDocument();
    await waitFor(() => expect(screen.queryByRole('button', { name: 'Sign Out… Session bob000' })).toBeNull());
  });

  test('Sign Out of a session that ended elsewhere: the dialog closes with the sentence and the row goes (R18-4)', async () => {
    http.on('GET', '/_/api/admin/sessions', json({ sessions: [BOB, MINE] }));
    http.on('DELETE', '/_/api/admin/sessions/bob0000000', gone('session'));
    const user = userEvent.setup();
    screenOf(page());
    await user.click(await screen.findByRole('button', { name: 'Sign Out… Session bob000' }));
    const ask = screen.getByRole('alertdialog', { name: 'Sign Out This Session?' });
    http.on('GET', '/_/api/admin/sessions', json({ sessions: [MINE] }));
    await user.click(within(ask).getByRole('button', { name: 'Sign Out' }));
    expect(await screen.findByText('This session no longer exists.')).toBeInTheDocument();
    await waitFor(() => expect(screen.queryByRole('alertdialog')).toBeNull());
    await waitFor(() => expect(screen.queryByRole('button', { name: 'Sign Out… Session bob000' })).toBeNull());
  });

  test('Sign Out Every Session of an identity: with one instance and no session, nothing to sign out; else it asks and reports', async () => {
    http.on('GET', '/_/api/admin/sessions', json({ sessions: [BOB, MINE] }));
    http.on('POST', '/_/api/admin/sessions/revoke-user', json({ revoked: 1, revoked_local: 1, persisted: true, pushed: false, propagation_bound_secs: null }));
    const user = userEvent.setup();
    screenOf(page());
    const field = await screen.findByRole('textbox', { name: 'Identity' });
    const every = screen.getByRole('button', { name: 'Sign Out Every Session…' });
    expect(every).toBeDisabled();
    // R8-17: the disabled button names its reason in visible text.
    const why = document.getElementById(every.getAttribute('aria-describedby') ?? '');
    expect(why).toHaveTextContent('Type an identity first.');
    await user.type(field, 'AKNOBODY{Enter}');
    expect(every).not.toHaveAttribute('aria-describedby');
    const none = screen.getByRole('dialog', { name: 'Nothing to Sign Out' });
    expect(none).toHaveTextContent('No live session uses AKNOBODY');
    await user.click(within(none).getByRole('button', { name: 'Close' }));
    expect(http.callsTo('POST', '/_/api/admin/sessions/revoke-user')).toHaveLength(0);
    await user.clear(field);
    await user.type(field, 'AKBOB');
    await user.click(screen.getByRole('button', { name: 'Sign Out Every Session…' }));
    const ask = screen.getByRole('alertdialog', { name: 'Sign Out the Session of AKBOB?' });
    await user.click(within(ask).getByRole('button', { name: 'Sign Out' }));
    expect(await screen.findByText('1 session signed out')).toBeInTheDocument();
    expect(http.callsTo('POST', '/_/api/admin/sessions/revoke-user')[0].body).toEqual({ identity: 'AKBOB' });
    expect(field).toHaveValue('');
  });

  test('nobody signed in, and a failed load with Retry', async () => {
    http.on('GET', '/_/api/admin/sessions', json({ error: 'boom' }, 500));
    const user = userEvent.setup();
    screenOf(page());
    expect(await screen.findByRole('heading', { name: 'Sessions Cannot Be Loaded' })).toBeInTheDocument();
    http.on('GET', '/_/api/admin/sessions', json({ sessions: [] }));
    await user.click(screen.getByRole('button', { name: 'Retry' }));
    expect(await screen.findByRole('heading', { name: 'Nobody Is Signed In' })).toBeInTheDocument();
  });
});

describe('Audit log', () => {
  const page = (search = '') => <AuditLogList search={search} navigate={navigate} onSessionExpired={vi.fn()} />;
  const entry = (timestamp: string, action: string, user: string, path = '', cls: 'record' | 'traffic' = 'record') => ({ timestamp, class: cls, action, user, target: '', ip: '10.0.0.1', ua: '', bucket: '', path });

  test('newest first; a refusal stands out; the URL filter applies; Refresh Automatically polls', async () => {
    http.on('GET', '/_/api/admin/audit', json({ limit: 500, entries: [entry('2026-12-14T10:00:00Z', 'delete_user', 'root'), entry('2026-12-14T11:00:00Z', 'login_failed', 'mallory')] }));
    const user = userEvent.setup();
    screenOf(page('?q=root'));
    const table = await screen.findByRole('table', { name: 'Audit entries' });
    expect(within(table).getAllByRole('row')).toHaveLength(2);
    expect(table).toHaveTextContent('Delete user');
    expect(screen.getByText('1 of 2 entries')).toBeInTheDocument();
    expect(screen.getByRole('searchbox', { name: 'Filter entries' })).toHaveValue('root');
    await user.clear(screen.getByRole('searchbox', { name: 'Filter entries' }));
    expect(navigate).toHaveBeenLastCalledWith('/_/admin/diagnostics/audit?ui=next', { replace: true });
    const auto = screen.getByRole('switch', { name: /^Refresh Automatically/ });
    expect(auto).not.toBeChecked();
    await user.click(auto);
    expect(auto).toBeChecked();
  });

  test('a refused request with no user shows "Not signed in" over the address and the reason in words, with no lone dash', async () => {
    const e = { ...entry('2026-12-14T11:00:00Z', 'login_failed', '', '', 'traffic'), target: 'missing_header', ip: '88.198.43.77' };
    http.on('GET', '/_/api/admin/audit', json({ limit: 1000, entries: [e] }));
    screenOf(page(''));
    const table = await screen.findByRole('table', { name: 'Audit entries' });
    const row = within(table).getAllByRole('row')[1];
    expect(row).toHaveTextContent('Not signed in');
    expect(row).toHaveTextContent('88.198.43.77');
    expect(row).toHaveTextContent('No credentials sent');
    expect(row).not.toHaveTextContent('missing_header');
    expect(row).not.toHaveTextContent('—');
  });

  test('the class filter shows records or traffic from the URL; the request asks for both rings', async () => {
    http.on('GET', '/_/api/admin/audit', json({ limit: 1000, entries: [entry('2026-12-14T10:00:00Z', 'delete_user', 'root'), entry('2026-12-14T11:00:00Z', 'login_failed', 'anonymous', '', 'traffic')] }));
    screenOf(page('?class=traffic'));
    const table = await screen.findByRole('table', { name: 'Audit entries' });
    expect(within(table).getAllByRole('row')).toHaveLength(2);
    expect(table).toHaveTextContent('Login failed');
    expect(table).not.toHaveTextContent('Delete user');
    expect(screen.getByText('1 of 2 entries')).toBeInTheDocument();
    expect(http.callsTo('GET', '/_/api/admin/audit')[0].path).toContain('limit=200000');
  });

  test('no entries; no match offers Clear Filter', async () => {
    http.on('GET', '/_/api/admin/audit', json({ limit: 500, entries: [entry('2026-12-14T10:00:00Z', 'login', 'root')] }));
    const user = userEvent.setup();
    screenOf(page('?q=zzz'));
    expect(await screen.findByRole('heading', { name: 'No Entries Match' })).toBeInTheDocument();
    await user.click(screen.getByRole('button', { name: 'Clear Filter' }));
    expect(navigate).toHaveBeenLastCalledWith('/_/admin/diagnostics/audit?ui=next', { replace: true });
  });
});

describe('Event log', () => {
  const event = (id: number, status: string, over: object = {}) => ({
    id,
    kind: 'object_created',
    bucket: 'releases',
    key: `k${id}.zip`,
    source: 'put',
    occurred_at: 1_700_000_000,
    payload: {},
    status,
    attempts: status === 'failed' ? 5 : 0,
    next_attempt_at: null,
    claimed_by: null,
    claimed_at: null,
    delivered_at: null,
    last_error: status === 'failed' ? 'HTTP 500 from hook' : null,
    created_at: 1_700_000_000,
    deliveries: [],
    ...over,
  });
  const answer = (rows: object[], total: number, failed = 1) => ({
    rows,
    counts: { pending: total - failed, in_progress: 0, delivered: 0, failed },
    total,
    limit: 50,
    offset: 0,
    status: null,
    sort: 'occurred_at',
    order: 'desc',
    delivery_enabled: true,
    delivery_active: true,
    delivery_state: 'failing',
  });
  const page = (search = '') => <EventLogList search={search} navigate={navigate} onSessionExpired={vi.fn()} />;

  test('the server pages and sorts from the URL; Next Page and the status filter go to the URL', async () => {
    http.on('GET', '/_/api/admin/event-outbox', json(answer([event(1, 'failed'), event(2, 'pending')], 120)));
    const user = userEvent.setup();
    screenOf(page('?page=2&sort=key-asc'));
    const table = await screen.findByRole('table', { name: 'Events' });
    const call = http.callsTo('GET', '/_/api/admin/event-outbox')[0];
    expect(call.path.split('?')[1]).toBe('limit=50&offset=50&sort=key&order=asc');
    expect(table).toHaveTextContent('releases/k1.zip');
    expect(table).toHaveTextContent('HTTP 500 from hook');
    expect(screen.getByText('Delivery is failing')).toBeInTheDocument();
    expect(screen.getByText('51–52 of 120')).toBeInTheDocument();
    await user.click(screen.getByRole('button', { name: 'Next Page' }));
    expect(navigate).toHaveBeenLastCalledWith('/_/admin/integrations/event-outbox?ui=next&sort=key-asc&page=3', { replace: true });
    await user.selectOptions(screen.getByRole('combobox', { name: 'Status' }), 'failed');
    expect(navigate).toHaveBeenLastCalledWith('/_/admin/integrations/event-outbox?ui=next&status=failed&sort=key-asc', { replace: true });
  });

  // R10-8: a phone has no room to cut a path in the middle: the whole path wraps.
  test('at phone width the object path is whole text, not cut in the middle', async () => {
    const key = 'uploads/2026/very/long/folder/name/that/does/not/fit/a-phone-1-renamed.txt';
    http.on('GET', '/_/api/admin/event-outbox', json(answer([event(1, 'pending', { key })], 1, 0)));
    const width = window.innerWidth;
    window.innerWidth = 390;
    try {
      screenOf(page());
      const path = await screen.findByText(`releases/${key}`);
      expect(path.closest('[data-truncate]')).toBeNull();
    } finally {
      window.innerWidth = width;
    }
  });

  test('Requeue of an event that was deleted elsewhere says so and the row goes (R20 gone class)', async () => {
    let rows = [event(1, 'failed'), event(2, 'pending')];
    http.on('GET', '/_/api/admin/event-outbox', () => json(answer(rows, rows.length)));
    http.on('POST', '/_/api/admin/event-outbox/1/requeue', () => {
      rows = [rows[1]];
      return gone('event');
    });
    const user = userEvent.setup();
    screenOf(page());
    const table = await screen.findByRole('table', { name: 'Events' });
    await user.click(within(table).getByRole('button', { name: 'Requeue' }));
    expect(await screen.findByText('This event no longer exists.')).toBeInTheDocument();
    await waitFor(() => expect(within(screen.getByRole('table', { name: 'Events' })).queryByRole('button', { name: 'Requeue' })).toBeNull());
  });

  test('Requeue on a failed row; a failed request is a toast with Retry; Delete Failed Events asks first', async () => {
    http.on('GET', '/_/api/admin/event-outbox', json(answer([event(1, 'failed'), event(2, 'pending')], 2)));
    http.on('POST', '/_/api/admin/event-outbox/1/requeue', json({ error: 'nope' }, 503));
    http.on('POST', '/_/api/admin/event-outbox/purge-failed', json({ purged: 1 }));
    const user = userEvent.setup();
    screenOf(page());
    const table = await screen.findByRole('table', { name: 'Events' });
    expect(within(table).getAllByRole('button', { name: 'Requeue' })).toHaveLength(1);
    await user.click(within(table).getByRole('button', { name: 'Requeue' }));
    expect(await screen.findByText(/nope|permission/i)).toBeInTheDocument();
    http.on('POST', '/_/api/admin/event-outbox/1/requeue', json({ requeued: 1 }));
    await user.click(screen.getByRole('button', { name: 'Retry' }));
    expect(await screen.findByText('Event 1 requeued')).toBeInTheDocument();
    await user.click(screen.getByRole('button', { name: 'Delete Failed Events…' }));
    const ask = screen.getByRole('alertdialog', { name: 'Delete the Failed Event?' });
    await user.click(within(ask).getByRole('button', { name: 'Delete Failed Events' }));
    expect(await screen.findByText('1 failed event deleted')).toBeInTheDocument();
    expect(http.callsTo('POST', '/_/api/admin/event-outbox/purge-failed')).toHaveLength(1);
  });

  // R38-3: below the shell width the Occurred column is gone; the time of the next step moves under the status.
  test('at 360 px a retrying row and a delivered row still show their next-try and delivered time', async () => {
    const soon = Math.floor(Date.now() / 1000) + 40;
    const done = Math.floor(Date.now() / 1000) - 20;
    http.on(
      'GET',
      '/_/api/admin/event-outbox',
      json(
        answer(
          [
            event(1, 'pending', { attempts: 2, next_attempt_at: soon, last_error: 'webhook deadhook: Connection refused.' }),
            event(2, 'delivered', { attempts: 1, delivered_at: done }),
          ],
          2,
          0,
        ),
      ),
    );
    const width = window.innerWidth;
    window.innerWidth = 360;
    try {
      screenOf(page());
      const table = await screen.findByRole('table', { name: 'Events' });
      const retrying = within(table).getByText('Retrying').closest('.next-lines') as HTMLElement;
      expect(retrying).toHaveTextContent(/Next try in (39|40)s/);
      expect(retrying).toHaveTextContent('Connection refused');
      const delivered = within(table).getByText('Delivered').closest('.next-lines') as HTMLElement;
      expect(delivered).toHaveTextContent(/Delivered (19|2\d)s ago/);
    } finally {
      window.innerWidth = width;
    }
  });

  // R38-4: the per-destination state of an event, as the classic page shows it.
  test('a row with deliveries opens a dialog of its destinations: who took it, who failed, with error and next try', async () => {
    const soon = Math.floor(Date.now() / 1000) + 40;
    const now = Math.floor(Date.now() / 1000);
    const deliveries = [
      { endpoint_id: 'a', label: 'webhook rcv', status: 'delivered', attempts: 1, last_error: null, updated_at: now - 30 },
      { endpoint_id: 'b', label: 'slack slackdead', status: 'failed', attempts: 3, last_error: 'The host name was not found.', updated_at: now - 5 },
      { endpoint_id: 'c', label: null, status: 'failed', attempts: 3, last_error: 'Connection refused', updated_at: now - 5 },
    ];
    http.on('GET', '/_/api/admin/event-outbox', json(answer([event(7, 'pending', { attempts: 3, next_attempt_at: soon, deliveries }), event(8, 'pending')], 2, 0)));
    const user = userEvent.setup();
    screenOf(page());
    const table = await screen.findByRole('table', { name: 'Events' });
    // Only an event with deliveries has a destination view.
    expect(within(table).getAllByRole('button', { name: 'Destinations' })).toHaveLength(1);
    await user.click(within(table).getByRole('button', { name: 'Destinations' }));
    const dialog = await screen.findByRole('dialog', { name: 'Destinations of Event 7' });
    expect(within(dialog).queryByRole('button', { name: /^close$/i, description: undefined })).not.toBeNull();
    const took = within(dialog).getByText('webhook rcv').closest('.kit-row') as HTMLElement;
    expect(took).toHaveTextContent('Delivered');
    expect(took).toHaveTextContent('1 attempt');
    const failed = within(dialog).getByText('slack slackdead').closest('.kit-row') as HTMLElement;
    // The event still has retries, so the destination is retrying, as the row says (R39-3).
    expect(failed).toHaveTextContent('Retrying');
    expect(failed).not.toHaveTextContent('Failed');
    expect(failed).toHaveTextContent('3 attempts');
    expect(failed).toHaveTextContent(/Next try in (39|40)s/);
    expect(failed).toHaveTextContent('The host name was not found');
    const removed = within(dialog).getByText('A destination that is no longer configured').closest('.kit-row') as HTMLElement;
    expect(removed).toHaveTextContent('Connection refused');
    await user.click(within(dialog).getByRole('button', { name: 'Close' }));
    expect(screen.queryByRole('dialog', { name: 'Destinations of Event 7' })).toBeNull();
  });

  test('a destination of an event that used up its retries says Failed (R39-3)', async () => {
    const now = Math.floor(Date.now() / 1000);
    const deliveries = [{ endpoint_id: 'b', label: 'slack slackdead', status: 'failed', attempts: 8, last_error: 'The host name was not found.', updated_at: now - 5 }];
    http.on('GET', '/_/api/admin/event-outbox', json(answer([event(9, 'failed', { attempts: 8, deliveries })], 1, 0)));
    const user = userEvent.setup();
    screenOf(page());
    await user.click(await screen.findByRole('button', { name: 'Destinations' }));
    const dialog = await screen.findByRole('dialog', { name: 'Destinations of Event 9' });
    const row = within(dialog).getByText('slack slackdead').closest('.kit-row') as HTMLElement;
    expect(row).toHaveTextContent('Failed');
    expect(row).not.toHaveTextContent('Retrying');
  });

  test('no events at all: only Refresh Automatically remains', async () => {
    http.on('GET', '/_/api/admin/event-outbox', json(answer([], 0, 0)));
    screenOf(page());
    expect(await screen.findByRole('heading', { name: 'No Events' })).toBeInTheDocument();
    // Nothing to pick or act on: no status choice, no failed-event actions; Refresh Automatically stays.
    expect(screen.queryByRole('combobox', { name: 'Status' })).toBeNull();
    expect(screen.queryByRole('heading', { name: 'Failed Events' })).toBeNull();
    expect(screen.getByRole('switch', { name: /^Refresh Automatically/ })).toBeInTheDocument();
  });
});
