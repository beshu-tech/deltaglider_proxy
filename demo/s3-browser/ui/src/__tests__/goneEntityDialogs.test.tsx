// R54-1: a dialog write that meets a deleted group or provider closes the dialog, says which one, and reads the lists again.
import { screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { RouterProvider } from 'react-aria-components';
import { beforeEach, expect, test, vi } from 'vitest';
import { ToastProvider } from '../kit/Toast';
import { ExternalAuthView } from '../next/ExternalAuthPage';
import { gone, json, mockFetch } from '../test/fetchMock';
import { renderWithQuery } from '../test/render';

const EXT = '/_/api/admin/ext-auth';
const P1 = { id: 1, name: 'idp-one', provider_type: 'oidc', enabled: true, priority: 0, display_name: 'IdP One', client_id: 'cid', client_secret: '****', issuer_url: 'https://idp.example', scopes: 'openid email', extra_config: {}, created_at: '', updated_at: '', version: 'p1' };
const G1 = { id: 3, name: 'g1', description: '', permissions: [], member_ids: [], created_at: '', version: 'g1' };

let http: ReturnType<typeof mockFetch>;

beforeEach(() => {
  http = mockFetch();
  http.on('GET', `${EXT}/providers`, json([P1]));
  http.on('GET', `${EXT}/mappings`, json([]));
  http.on('GET', `${EXT}/identities`, json([]));
  http.on('GET', '/_/api/admin/groups', json([G1]));
  http.on('GET', '/_/api/admin/users', json([]));
  http.on('GET', '/_/api/admin/buckets', json({ buckets: [] }));
  http.on('GET', '/_/api/admin/config', json({ iam_mode: 'gui', env_overrides: [], oauth_callback_url: 'https://proxy.example/cb' }));
});

async function pressAddRule() {
  const user = userEvent.setup();
  renderWithQuery(
    <RouterProvider navigate={vi.fn()}>
      <ToastProvider>
        <ExternalAuthView onSessionExpired={vi.fn()} />
      </ToastProvider>
    </RouterProvider>,
  );
  await user.click(await screen.findByRole('button', { name: 'Add Rule…' }));
  const dialog = await screen.findByRole('dialog', { name: 'Add Rule' });
  await user.type(within(dialog).getByRole('textbox', { name: 'Value' }), 'co.com');
  const group = within(dialog).getByRole('combobox', { name: 'Group' });
  await user.selectOptions(group, within(group).getAllByRole('option')[1]);
  await user.click(within(dialog).getByRole('button', { name: 'Add Rule' }));
  return dialog;
}

test.each([['group'], ['provider']] as const)('R54-1 Add Rule with a %s that another admin deleted closes the dialog, names it, and reads the lists again', async (entity) => {
  http.on('POST', `${EXT}/mappings`, gone(entity));
  const groupReads = () => http.callsTo('GET', '/_/api/admin/groups').length;
  const before = groupReads();
  const dialog = await pressAddRule();
  expect(await screen.findByText(`This ${entity} no longer exists.`)).toBeInTheDocument();
  await waitFor(() => expect(dialog).not.toBeInTheDocument());
  expect(http.callsTo('POST', `${EXT}/mappings`)).toHaveLength(1);
  await waitFor(() => expect(groupReads()).toBeGreaterThan(before));
});
