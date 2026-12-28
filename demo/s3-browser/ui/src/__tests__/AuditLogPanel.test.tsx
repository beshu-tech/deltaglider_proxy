/**
 * AuditLogPanel reads the audit ring: rows, the empty explainer, a fetch
 * failure, the client-side filter, and the 3 s auto-refresh.
 */
import { act, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import AuditLogPanel from '../components/AuditLogPanel';
import { json, mockFetch } from '../test/fetchMock';
import { renderWithQuery } from '../test/render';

const AUDIT = '/_/api/admin/audit';
const entry = (action: string, user: string, bucket = '') => ({
  timestamp: '2026-10-30T10:00:00Z', action, user, target: '', ip: '10.0.0.7', ua: '', bucket, path: '',
});

let http: ReturnType<typeof mockFetch>;
beforeEach(() => {
  http = mockFetch();
});
afterEach(() => {
  vi.useRealTimers();
  vi.unstubAllGlobals();
});

test('lists the entries and filters them client-side', async () => {
  http.on('GET', AUDIT, json({ entries: [entry('login', 'dana'), entry('delete_object', 'ci-uploader', 'releases')] }));
  const user = userEvent.setup();
  renderWithQuery(<AuditLogPanel />);
  // UX harvest C41: the count is stated once.
  expect(await screen.findByText('2 entries')).toBeInTheDocument();
  expect(screen.queryByText(/Showing 2/)).toBeNull();
  expect(http.callsTo('GET', AUDIT)[0].path).toBe('/_/api/admin/audit?limit=200000');
  await user.type(screen.getByRole('textbox', { name: 'Filter audit entries' }), 'releases');
  expect(screen.getByText('1 of 2 shown')).toBeInTheDocument();
  expect(screen.queryByText('dana')).toBeNull();
});

test('an empty ring explains what gets recorded', async () => {
  http.on('GET', AUDIT, json({ entries: [] }));
  renderWithQuery(<AuditLogPanel />);
  expect(await screen.findByText('No audit entries yet')).toBeInTheDocument();
});

test('a fetch failure shows ONE error state with Retry, and no empty state (UX harvest D17)', async () => {
  http.on('GET', AUDIT, json({ error: 'ring unavailable' }, 500));
  renderWithQuery(<AuditLogPanel />);
  const alert = await screen.findByRole('alert');
  expect(alert).toHaveTextContent('Could not load the audit log');
  expect(alert).toHaveTextContent('Ring unavailable.');
  expect(alert).not.toHaveTextContent('(500)');
  expect(screen.getByRole('button', { name: /Retry/ })).toBeInTheDocument();
  expect(screen.queryByText('No audit entries yet')).toBeNull();
});

test('a phone shows one card per entry instead of a sideways-scrolling table (UX harvest D40)', async () => {
  vi.stubGlobal('innerWidth', 390);
  http.on('GET', AUDIT, json({ entries: [entry('login', 'dana', 'releases')] }));
  renderWithQuery(<AuditLogPanel />);
  const list = await screen.findByRole('list', { name: 'Audit entries' });
  expect(list).toHaveTextContent('dana · 10.0.0.7 · releases');
  expect(screen.queryByText('Target / path')).toBeNull();
});

test('an expired session sends the user to sign in', async () => {
  http.on('GET', AUDIT, json({ error: 'unauthorized' }, 401));
  const onSessionExpired = vi.fn();
  renderWithQuery(<AuditLogPanel onSessionExpired={onSessionExpired} />);
  await waitFor(() => expect(onSessionExpired).toHaveBeenCalled());
  expect(screen.queryByText(/Could not load/)).toBeNull();
});

test('auto-refresh polls every 3 s only while switched on', async () => {
  vi.useFakeTimers({ shouldAdvanceTime: true });
  http.on('GET', AUDIT, json({ entries: [entry('login', 'dana')] }));
  const user = userEvent.setup({ advanceTimers: vi.advanceTimersByTime });
  renderWithQuery(<AuditLogPanel />);
  await screen.findByText('1 entry');
  await act(() => vi.advanceTimersByTimeAsync(7000));
  expect(http.callsTo('GET', AUDIT)).toHaveLength(1);
  await user.click(screen.getByRole('switch', { name: 'Auto-refresh every 3 seconds' }));
  await act(() => vi.advanceTimersByTimeAsync(3100));
  await waitFor(() => expect(http.callsTo('GET', AUDIT)).toHaveLength(2));
});

test('an entry with no user reads "Not signed in" and its reason in words, not a bare dash', async () => {
  http.on('GET', AUDIT, json({ entries: [{ ...entry('login_failed', ''), target: 'missing_header' }] }));
  renderWithQuery(<AuditLogPanel />);
  expect(await screen.findByText('Not signed in')).toBeInTheDocument();
  expect(screen.getByText('No credentials sent')).toBeInTheDocument();
  expect(screen.queryByText('missing_header')).toBeNull();
});

// R40-6: the new interface has a Class filter (All, Records, Traffic); the classic list showed both classes mixed.
test('a Class filter shows the records or the traffic, like the new interface', async () => {
  const classed = (action: string, kind: 'record' | 'traffic') => ({ ...entry(action, 'dana'), class: kind });
  http.on('GET', AUDIT, json({ entries: [classed('create_user', 'record'), classed('get_object', 'traffic'), classed('put_object', 'traffic')] }));
  const user = userEvent.setup();
  renderWithQuery(<AuditLogPanel />);
  expect(await screen.findByText('3 entries')).toBeInTheDocument();
  const group = screen.getByRole('radiogroup', { name: 'Class' });
  await user.click(within(group).getByText('Records'));
  expect(screen.getByText('1 of 3 shown')).toBeInTheDocument();
  expect(screen.getByText(/create.user/i)).toBeInTheDocument();
  expect(screen.queryByText(/get.object/i)).toBeNull();
  await user.click(within(group).getByText('Traffic'));
  expect(screen.getByText('2 of 3 shown')).toBeInTheDocument();
  expect(screen.queryByText(/create.user/i)).toBeNull();
  await user.click(within(group).getByText('All'));
  expect(await screen.findByText('3 entries')).toBeInTheDocument();
});
