// R23-7: the server's "exists" sentence (with its full stop) is a field error that goes with the name. R23-8: Create shows its busy text.
import { screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import UsersPanel from '../components/UsersPanel';
import { mockBucketList } from '../test/buckets';
import { json, mockFetch } from '../test/fetchMock';
import { renderWithQuery } from '../test/render';

let http: ReturnType<typeof mockFetch>;
const dana = { id: 1, name: 'dana', access_key_id: 'AKDANA', enabled: true, created_at: '', permissions: [], group_ids: [] };

beforeEach(() => {
  http = mockFetch();
  mockBucketList(http);
  http.on('GET', '/_/api/admin/users', json([dana]));
  http.on('GET', '/_/api/admin/config', json({ iam_mode: 'gui', access_key_id: 'AKBOOTSTRAP', env_overrides: [] }));
  http.on('GET', '/_/api/admin/policies', json([]));
  http.on('GET', '/_/api/admin/groups', json([]));
});
afterEach(() => vi.unstubAllGlobals());

test('the server sentence with a full stop shows on the field, and it goes when the name changes', async () => {
  http.on('POST', '/_/api/admin/users', json({ error: 'conflict', message: 'A user with this name exists.' }, 409));
  const user = userEvent.setup();
  renderWithQuery(<UsersPanel />);
  await user.click(await screen.findByTestId('md-new-users'));
  const name = await screen.findByRole('textbox', { name: 'Name' });
  await user.type(name, 'dana');
  await user.click(screen.getByRole('button', { name: 'Create user' }));
  await waitFor(() => expect(name).toHaveAttribute('aria-invalid', 'true'));
  expect(name).toHaveAccessibleDescription(/A user with this name exists/);
  // No second box above the form, and no "Details".
  expect(screen.queryByText('Details')).toBeNull();
  await user.type(name, '2');
  await waitFor(() => expect(name).not.toHaveAttribute('aria-invalid', 'true'));
  expect(screen.queryByText(/A user with this name exists/)).toBeNull();
  await user.clear(name);
  await user.type(name, 'a/b');
  await user.click(screen.getByRole('button', { name: 'Create user' }));
  expect(await screen.findAllByText(/Use letters, digits/)).not.toHaveLength(0);
  expect(screen.queryByText(/A user with this name exists/)).toBeNull();
});

test('Create shows its busy text and cannot be pressed again', async () => {
  let release: () => void = () => {};
  const held = new Promise<void>((r) => { release = r; });
  http.on('POST', '/_/api/admin/users', () => held.then(() => json({ ...dana, id: 2, name: 'new-one', secret_access_key: 'S' })));
  const user = userEvent.setup();
  renderWithQuery(<UsersPanel />);
  await user.click(await screen.findByTestId('md-new-users'));
  await user.type(await screen.findByRole('textbox', { name: 'Name' }), 'new-one');
  await user.click(screen.getByRole('button', { name: 'Create user' }));
  const busy = await screen.findByRole('button', { name: 'Creating the user…' });
  expect(busy).toBeDisabled();
  expect(busy).toHaveTextContent('Creating the user…');
  release();
  await waitFor(() => expect(http.callsTo('POST', '/_/api/admin/users')).toHaveLength(1));
});
