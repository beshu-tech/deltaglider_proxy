// Client setup at the secret step (#213): masked in the page, full on the clipboard, gone after close.
import { screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { RouterProvider } from 'react-aria-components';
import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import { ToastProvider } from '../kit/Toast';
import { UserDetail, UsersList } from '../next/UsersPage';
import { json, mockFetch } from '../test/fetchMock';
import { renderWithQuery } from '../test/render';

// A fixed test value, never a real key.
const SECRET = 'TESTSECRETabcdefghijklmnopqrstuvwxyz0123';
const ROTATED = 'ROTATEDSECRETabcdefghijklmnopqrstuvwxyz9';
const CI = { id: 3, name: 'ci-uploader', access_key_id: 'AKCIUPLOADER01', enabled: true, created_at: '2026-12-01 10:00:00', permissions: [], group_ids: [], version: 'u1' };

let http: ReturnType<typeof mockFetch>;
const navigate = vi.fn();

beforeEach(() => {
  http = mockFetch();
  vi.stubGlobal('isSecureContext', true);
  http.on('GET', '/_/api/admin/users', json([CI]));
  http.on('GET', '/_/api/admin/groups', json([]));
  http.on('GET', '/_/api/admin/config', json({ iam_mode: 'gui', env_overrides: [], public_url: 'https://s3.acme.example/' }));
  http.on('GET', '/_/api/admin/policies', json([]));
  http.on('GET', '/_/api/admin/buckets', json({ buckets: [] }));
});
afterEach(() => vi.unstubAllGlobals());

const screenOf = (ui: React.ReactElement) =>
  renderWithQuery(
    <RouterProvider navigate={navigate}>
      <ToastProvider>{ui}</ToastProvider>
    </RouterProvider>,
  );

/** Every place a secret could stay: the page, the query cache, the mutation cache. */
function secretPlaces(client: ReturnType<typeof screenOf>['client']): string {
  const queries = client.getQueryCache().getAll().map((q) => q.state.data);
  const mutations = client.getMutationCache().getAll().map((m) => [m.state.data, m.state.variables]);
  return `${document.body.innerHTML}\n${JSON.stringify(queries)}\n${JSON.stringify(mutations)}`;
}

async function createUser(user: ReturnType<typeof userEvent.setup>) {
  http.on('POST', '/_/api/admin/users', json({ id: 7, name: 'release-bot', access_key_id: 'AKRELEASEBOT7Q2X', secret_access_key: SECRET, enabled: true, created_at: '', permissions: [] }, 201));
  const dialog = await screen.findByRole('dialog', { name: 'New User' });
  await user.type(within(dialog).getByRole('textbox', { name: 'Name' }), 'release-bot');
  await user.click(within(dialog).getByRole('button', { name: 'Create User' }));
  return screen.findByRole('dialog', { name: 'User Created' });
}

test('the secret step shows the client setup for three clients at the public URL, the secret masked', async () => {
  const user = userEvent.setup();
  screenOf(<UsersList search="" navigate={navigate} onSessionExpired={vi.fn()} creating onCreatingChange={vi.fn()} />);
  const step = await createUser(user);
  const setup = within(step).getByRole('region', { name: 'Client Setup' });
  const clients = within(setup).getByRole('radiogroup', { name: 'Client Setup' });
  expect(within(clients).getAllByRole('radio').map((r) => r.closest('label')?.textContent)).toEqual(['AWS CLI', 'rclone', 'boto3']);
  // The endpoint is the proxy's public URL, without its trailing slash.
  await waitFor(() => expect(setup).toHaveTextContent('endpoint_url = https://s3.acme.example'));
  expect(setup).toHaveTextContent('addressing_style = path');
  expect(setup).toHaveTextContent('aws_access_key_id = AKRELEASEBOT7Q2X');
  expect(step.innerHTML).not.toContain(SECRET);

  await user.click(within(clients).getByText('rclone'));
  expect(setup).toHaveTextContent('force_path_style = true');
  expect(step.innerHTML).not.toContain(SECRET);
  await user.click(within(clients).getByText('boto3'));
  expect(setup).toHaveTextContent('"addressing_style": "path"');
  expect(step.innerHTML).not.toContain(SECRET);
});

test('Copy puts the full file on the clipboard and counts as saved: Close then closes at once', async () => {
  const user = userEvent.setup();
  const onClose = vi.fn();
  screenOf(<UsersList search="" navigate={navigate} onSessionExpired={vi.fn()} creating onCreatingChange={onClose} />);
  const step = await createUser(user);
  await user.click(within(step).getByRole('button', { name: 'Copy ~/.aws/credentials' }));
  await waitFor(async () => expect(await navigator.clipboard.readText()).toBe(`[release-bot]\naws_access_key_id = AKRELEASEBOT7Q2X\naws_secret_access_key = ${SECRET}\n`));
  await user.click(within(step).getByRole('button', { name: 'Copy Command' }));
  await waitFor(async () => expect(await navigator.clipboard.readText()).toBe('aws --profile release-bot s3 ls'));
  await user.keyboard('{Escape}');
  expect(onClose).toHaveBeenCalledTimes(1);
});

test('after a rotation, the client setup shows the new keys; after close no secret stays anywhere', async () => {
  const user = userEvent.setup();
  http.on('PUT', '/_/api/admin/users/3', json({ ...CI, secret_access_key: ROTATED }));
  const view = screenOf(<UserDetail name="ci-uploader" navigate={navigate} onSessionExpired={vi.fn()} />);
  await user.click(await screen.findByRole('button', { name: 'Rotate Secret Key…' }));
  await user.click(within(await screen.findByRole('alertdialog')).getByRole('button', { name: 'Rotate Secret Key' }));
  const step = await screen.findByRole('dialog', { name: 'Secret Key Rotated' });
  const setup = within(step).getByRole('region', { name: 'Client Setup' });
  expect(setup).toHaveTextContent('aws_access_key_id = AKCIUPLOADER01');
  expect(step.innerHTML).not.toContain(ROTATED);
  await user.click(within(step).getByRole('button', { name: 'Copy ~/.aws/credentials' }));
  await waitFor(async () => expect(await navigator.clipboard.readText()).toContain(`aws_secret_access_key = ${ROTATED}`));
  await user.click(within(step).getByRole('button', { name: 'Close' }));
  await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
  await waitFor(() => expect(secretPlaces(view.client)).not.toContain(ROTATED));
});

test('with no public URL the snippets name the page origin', async () => {
  const user = userEvent.setup();
  http.on('GET', '/_/api/admin/config', json({ iam_mode: 'gui', env_overrides: [], public_url: null }));
  screenOf(<UsersList search="" navigate={navigate} onSessionExpired={vi.fn()} creating onCreatingChange={vi.fn()} />);
  const step = await createUser(user);
  await waitFor(() => expect(within(step).getByRole('region', { name: 'Client Setup' })).toHaveTextContent(`endpoint_url = ${window.location.origin}`));
});
