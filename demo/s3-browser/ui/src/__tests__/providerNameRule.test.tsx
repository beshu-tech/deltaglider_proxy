/** Both interfaces check a provider name with the server's rule before a save, and show the server's refusal at the name field. */
import { screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { RouterProvider } from 'react-aria-components';
import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import AuthenticationPanel from '../components/AuthenticationPanel';
import { ToastProvider } from '../kit/Toast';
import { ExternalAuthView } from '../next/ExternalAuthPage';
import { json, mockFetch } from '../test/fetchMock';
import { renderWithQuery } from '../test/render';

const API = '/_/api/admin/ext-auth';
const REFUSAL = json({ error: 'invalid_request', message: 'Name: The authentication provider name cannot be one dot (.) or two dots (..).' }, 400);

let http: ReturnType<typeof mockFetch>;
beforeEach(() => {
  http = mockFetch();
  for (const p of ['providers', 'mappings', 'identities']) http.on('GET', `${API}/${p}`, json([]));
  http.on('GET', '/_/api/admin/groups', json([]));
  http.on('GET', '/_/api/admin/config', json({ iam_mode: 'gui', env_overrides: [], oauth_callback_url: 'https://proxy.example/cb' }));
});
afterEach(() => vi.unstubAllGlobals());

async function nextDialog() {
  const user = userEvent.setup();
  renderWithQuery(
    <RouterProvider navigate={vi.fn()}>
      <ToastProvider>
        <ExternalAuthView onSessionExpired={vi.fn()} />
      </ToastProvider>
    </RouterProvider>,
  );
  await user.click(await screen.findByRole('button', { name: 'Add Provider…' }));
  const dialog = await screen.findByRole('dialog', { name: 'Add Provider' });
  await user.type(within(dialog).getByRole('textbox', { name: 'Client ID' }), 'cid');
  await user.type(within(dialog).getByLabelText('Client Secret'), 's');
  return { user, dialog, name: within(dialog).getByRole('textbox', { name: 'Provider Name' }), add: within(dialog).getByRole('button', { name: 'Add Provider' }) };
}

test('new interface: a name outside the rule shows at the field and the action waits', async () => {
  const { user, name, add } = await nextDialog();
  for (const [typed, sentence] of [
    ['a:b/c', 'Use letters, digits, dots, dashes and underscores only'],
    ['has space', 'Remove the spaces. Use letters, digits, dots, dashes and underscores only'],
    ['p'.repeat(65), 'Use 64 characters or fewer'],
    ['..', 'A name cannot be one dot (.) or two dots (..)'],
  ]) {
    await user.clear(name);
    await user.type(name, typed);
    expect(name).toHaveAttribute('aria-invalid', 'true');
    expect(name).toHaveAccessibleDescription(sentence);
    expect(add).toBeDisabled();
  }
  expect(http.callsTo('POST', `${API}/providers`)).toHaveLength(0);
});

test("new interface: the server's name refusal shows at the name field", async () => {
  http.on('POST', `${API}/providers`, REFUSAL);
  const { user, name, add } = await nextDialog();
  await user.type(name, 'corp');
  await user.click(add);
  await waitFor(() => expect(name).toHaveAttribute('aria-invalid', 'true'));
  expect(name).toHaveAccessibleDescription('The authentication provider name cannot be one dot (.) or two dots (..)');
  await user.type(name, 'x');
  expect(name).not.toHaveAttribute('aria-invalid');
});

async function classicForm() {
  const user = userEvent.setup();
  renderWithQuery(<AuthenticationPanel />);
  await user.click(await screen.findByRole('button', { name: /New provider/ }));
  await user.type(screen.getByPlaceholderText('123456.apps.googleusercontent.com'), 'cid');
  return { user, name: screen.getByPlaceholderText('google-corp') };
}

test('classic interface: a name outside the rule shows at the field and nothing is sent', async () => {
  const { user, name } = await classicForm();
  await user.type(name, 'has space');
  await user.click(screen.getByRole('button', { name: 'Create' }));
  expect(await screen.findByText('Remove the spaces. Use letters, digits, dots, dashes and underscores only.')).toBeInTheDocument();
  expect(name).toHaveAttribute('aria-invalid', 'true');
  expect(http.callsTo('POST', `${API}/providers`)).toHaveLength(0);
});

test("classic interface: the server's name refusal shows at the name field", async () => {
  http.on('POST', `${API}/providers`, REFUSAL);
  const { user, name } = await classicForm();
  await user.type(name, 'corp');
  await user.click(screen.getByRole('button', { name: 'Create' }));
  await waitFor(() => expect(name).toHaveAttribute('aria-invalid', 'true'));
  expect(screen.getByText('The authentication provider name cannot be one dot (.) or two dots (..).')).toBeInTheDocument();
});
