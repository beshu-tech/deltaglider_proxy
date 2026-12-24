// Effective access on the user page (#213): the proxy's trace decides; the page sends the request line and shows the answer.
import { fireEvent, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { RouterProvider } from 'react-aria-components';
import { beforeEach, expect, test, vi } from 'vitest';
import { ToastProvider } from '../kit/Toast';
import { UserDetail } from '../next/UsersPage';
import { json, mockFetch } from '../test/fetchMock';
import { renderWithQuery } from '../test/render';

const ENGINEERING = { id: 1, name: 'Engineering', description: '', permissions: [{ id: 5, effect: 'Allow', actions: ['read'], resources: ['releases/*'] }], member_ids: [3], created_at: '' };
const CI = { id: 3, name: 'ci-uploader', access_key_id: 'AKCI', enabled: true, created_at: '2026-12-01 10:00:00', permissions: [{ id: 9, effect: 'Deny', actions: ['read'], resources: ['releases/secret/*'] }], group_ids: [1] };
const trace = (iam: object, sourceIp = '192.0.2.10') => json({ resolved: { source_ip: sourceIp }, admission: { decision: 'continue' }, anonymous_grant: null, per_resource_rules: false, listing_filtered: false, iam });

let http: ReturnType<typeof mockFetch>;
beforeEach(() => {
  http = mockFetch();
  http.on('GET', '/_/api/admin/users', json([CI]));
  http.on('GET', '/_/api/admin/groups', json([ENGINEERING]));
  http.on('GET', '/_/api/admin/config', json({ iam_mode: 'gui', env_overrides: [] }));
  http.on('GET', '/_/api/admin/policies', json([]));
  http.on('GET', '/_/api/admin/buckets', json({ buckets: [{ name: 'releases', creation_date: null, backend_name: 'main' }] }));
});

const open = () =>
  renderWithQuery(
    <RouterProvider navigate={vi.fn()}>
      <ToastProvider>
        <UserDetail name="ci-uploader" navigate={vi.fn()} onSessionExpired={vi.fn()} />
      </ToastProvider>
    </RouterProvider>,
  );
const traces = () => http.calls.filter((c) => c.path === '/_/api/admin/config/trace');

test('the Key field shows an example while it is empty, like Client IP Address (R9-11)', async () => {
  open();
  await screen.findByRole('heading', { name: 'Effective Access' });
  expect(screen.getByRole('textbox', { name: 'Key' })).toHaveAttribute('placeholder', 'builds/releases/app-1.0.zip');
});

test('a key: one trace with the user id; the answer names the deciding rule and its group', async () => {
  http.on('POST', '/_/api/admin/config/trace', trace({ user: 'ci-uploader', allowed: true, stage: 'policy', reason: 'allow_matched', action: 'read', list_scope: null, rules: [{ ...ENGINEERING.permissions[0], source: { kind: 'group', id: 1, name: 'Engineering' } }] }));
  open();
  await screen.findByRole('heading', { name: 'Effective Access' });
  const answer = screen.getByRole('status', { name: 'Effective access answer' });
  expect(answer).toHaveTextContent('Enter a key to see the answer');
  expect(traces()).toEqual([]);
  // Every letter changes the field in the same tick: the debounce, not the speed of a typist, makes it one request.
  const field = screen.getByRole('textbox', { name: 'Key' });
  for (const n of [1, 2, 3, 4, 5, 6, 7, 8, 9]) fireEvent.change(field, { target: { value: 'fw/v1.zip'.slice(0, n) } });
  await waitFor(() => expect(answer).toHaveTextContent('Allowed'));
  expect(answer).toHaveTextContent('A rule allows it, and no rule denies it');
  expect(answer).toHaveTextContent('From the group Engineering');
  expect(answer).toHaveTextContent('ci-uploader can read in releases');
  // No address given: the proxy took the admin's own, and the answer says so.
  expect(answer).toHaveTextContent('Checked as a request from 192.0.2.10');
  // Typing is debounced: one request for the whole key.
  expect(traces().map((c) => c.body)).toEqual([{ method: 'GET', path: '/releases/fw/v1.zip', user_id: 3 }]);
});

test('List with a prefix and a client IP: the list request line; a denial names the own Deny rule', async () => {
  const u = userEvent.setup();
  http.on('POST', '/_/api/admin/config/trace', trace({ user: 'ci-uploader', allowed: false, stage: 'policy', reason: 'explicit_deny', action: 'list', list_scope: null, rules: [{ ...CI.permissions[0], source: { kind: 'own' } }] }));
  open();
  await u.selectOptions(await screen.findByRole('combobox', { name: 'Action' }), 'list');
  await u.type(screen.getByRole('textbox', { name: 'Client IP Address' }), '10.0.0.7');
  await u.type(screen.getByRole('textbox', { name: 'Prefix' }), 'secret/');
  const answer = screen.getByRole('status', { name: 'Effective access answer' });
  // The answer is the same for every request: wait for the request that holds the whole input.
  const whole = { method: 'GET', path: '/releases', query: 'list-type=2&prefix=secret%2F', source_ip: '10.0.0.7', user_id: 3 };
  await waitFor(() => expect(traces()[traces().length - 1]?.body).toEqual(whole));
  await waitFor(() => expect(answer).toHaveTextContent('Denied'));
  expect(answer).toHaveTextContent('A deny rule matches; a deny wins over an allow');
  expect(answer).toHaveTextContent('Own rule');
  expect(answer).toHaveTextContent('ci-uploader cannot read under releases/secret/');
});

test('a refused trace shows the reason, not an answer', async () => {
  const u = userEvent.setup();
  http.on('POST', '/_/api/admin/config/trace', json({ error: 'not_found', message: 'User 3 not found' }, 404));
  open();
  await u.type(await screen.findByRole('textbox', { name: 'Key' }), 'k');
  const answer = screen.getByRole('status', { name: 'Effective access answer' });
  await waitFor(() => expect(answer).toHaveTextContent(/User 3 not found/i));
  expect(within(answer).queryByText('Allowed')).toBeNull();
});

test('the Bucket row is one disabled dropdown while the list loads, then a dropdown: it never turns into a text field', async () => {
  let release: () => void = () => {};
  const held = new Promise<void>((r) => (release = r));
  http.on('GET', '/_/api/admin/buckets', async () => {
    await held;
    return json({ buckets: [{ name: 'releases', creation_date: null, backend_name: 'main' }] });
  });
  open();
  await screen.findByRole('heading', { name: 'Effective Access' });
  expect(screen.queryByRole('textbox', { name: 'Bucket' })).toBeNull();
  expect(screen.getByRole('combobox', { name: 'Bucket' })).toBeDisabled();
  release();
  await waitFor(() => expect(screen.getByRole('combobox', { name: 'Bucket' })).toBeEnabled());
  expect(screen.getByRole('combobox', { name: 'Bucket' })).toHaveValue('releases');
  expect(screen.queryByRole('textbox', { name: 'Bucket' })).toBeNull();
});

test.each([
  ['no bucket', () => json({ buckets: [] })],
  ['a list that does not load', () => json({ error: 'internal', message: 'down' }, 500)],
])('%s: the Bucket row becomes a text field once, after the list is known', async (_name, reply) => {
  http.on('GET', '/_/api/admin/buckets', reply);
  open();
  await screen.findByRole('heading', { name: 'Effective Access' });
  expect(await screen.findByRole('textbox', { name: 'Bucket' })).toBeEnabled();
  expect(screen.queryByRole('combobox', { name: 'Bucket' })).toBeNull();
});
