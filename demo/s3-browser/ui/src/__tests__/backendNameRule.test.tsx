/** Both interfaces check a new backend name with the server's rule before a save, and show the server's refusal at the name field. */
import { fireEvent, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { RouterProvider } from 'react-aria-components';
import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import BackendsPanel from '../components/BackendsPanel';
import { ToastProvider } from '../kit/Toast';
import { BackendsList } from '../next/BackendsPage';
import { json, mockFetch } from '../test/fetchMock';
import { renderWithQuery } from '../test/render';

const BACKEND = {
  name: 'main', backend_type: 's3', path: null, endpoint: 'https://s3.example.com', region: 'eu-west-1',
  force_path_style: true, has_credentials: true, encryption: { mode: 'none', has_key: false, shim_active: false },
};
const REFUSAL = json({ success: false, error: 'The backend name is too long: the limit is 64 characters, and this name has 65.', requires_restart: false }, 400);

let http: ReturnType<typeof mockFetch>;
beforeEach(() => {
  http = mockFetch();
  http.on('GET', '/_/api/admin/backends', json({ backends: [BACKEND], default_backend: 'main' }));
  http.on('GET', '/_/api/admin/buckets', json({ buckets: [] }));
  http.on('GET', '/_/api/admin/config', json({ env_overrides: [], max_delta_ratio: 0.75 }));
  http.on('GET', '/_/api/admin/config/section/advanced', json({}));
  http.on('GET', '/_/api/admin/config/section/storage', json({ backends: [{ name: 'main', type: 's3' }] }));
  http.on('GET', '/_/api/admin/jobs', json({ jobs: [] }));
});
afterEach(() => vi.unstubAllGlobals());

async function nextDialog() {
  const user = userEvent.setup();
  renderWithQuery(
    <RouterProvider navigate={vi.fn()}>
      <ToastProvider>
        <BackendsList navigate={vi.fn()} onSessionExpired={vi.fn()} />
      </ToastProvider>
    </RouterProvider>,
  );
  await user.click(await screen.findByRole('button', { name: 'Add Backend…' }));
  const dialog = screen.getByRole('dialog', { name: 'Add Backend' });
  await user.type(within(dialog).getByRole('textbox', { name: 'Data Directory' }), '/srv/data');
  return { user, name: within(dialog).getByRole('textbox', { name: 'Name' }), add: within(dialog).getByRole('button', { name: 'Add Backend' }) };
}

test('new interface: a name outside the rule shows at the field and the action waits', async () => {
  const { user, name, add } = await nextDialog();
  for (const [typed, sentence] of [
    ['a:b', 'Use letters, digits, dots, dashes and underscores only'],
    ['has space', 'Remove the spaces. Use letters, digits, dots, dashes and underscores only'],
    ['b'.repeat(65), 'Use 64 characters or fewer'],
    ['..', 'A name cannot be one dot (.) or two dots (..)'],
  ]) {
    await user.clear(name);
    await user.type(name, typed);
    expect(name).toHaveAttribute('aria-invalid', 'true');
    expect(name).toHaveAccessibleDescription(sentence);
    expect(add).toBeDisabled();
  }
  expect(http.callsTo('POST', '/_/api/admin/backends')).toHaveLength(0);
});

test("new interface: the server's name refusal shows at the name field", async () => {
  http.on('POST', '/_/api/admin/backends', REFUSAL);
  const { user, name, add } = await nextDialog();
  await user.type(name, 'disk');
  await user.click(add);
  await waitFor(() => expect(name).toHaveAttribute('aria-invalid', 'true'));
  expect(name).toHaveAccessibleDescription('The backend name is too long: the limit is 64 characters, and this name has 65');
});

async function classicForm() {
  const user = userEvent.setup();
  renderWithQuery(<BackendsPanel />);
  await user.click(await screen.findByTestId('backends-add'));
  fireEvent.change(screen.getByTestId('backend-path'), { target: { value: '/srv/data' } });
  return { user, name: screen.getByTestId('backend-name') };
}

test('classic interface: a name outside the rule shows at the field and nothing is sent', async () => {
  const { user, name } = await classicForm();
  await user.type(name, '..');
  await user.click(screen.getByTestId('backend-create'));
  expect(await screen.findByText('A name cannot be one dot (.) or two dots (..).')).toBeInTheDocument();
  expect(name).toHaveAttribute('aria-invalid', 'true');
  expect(http.callsTo('POST', '/_/api/admin/backends')).toHaveLength(0);
});

test("classic interface: the server's name refusal shows at the name field", async () => {
  http.on('POST', '/_/api/admin/backends', REFUSAL);
  const { user, name } = await classicForm();
  await user.type(name, 'disk');
  await user.click(screen.getByTestId('backend-create'));
  await waitFor(() => expect(name).toHaveAttribute('aria-invalid', 'true'));
  expect(screen.getByText('The backend name is too long: the limit is 64 characters, and this name has 65.')).toBeInTheDocument();
});
