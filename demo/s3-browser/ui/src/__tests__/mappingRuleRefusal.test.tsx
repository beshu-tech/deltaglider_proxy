import { screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { RouterProvider } from 'react-aria-components';
import { beforeEach, expect, test, vi } from 'vitest';
import { ToastProvider } from '../kit/Toast';
import { ExternalAuthView } from '../next/ExternalAuthPage';
import { json, mockFetch } from '../test/fetchMock';
import { renderWithQuery } from '../test/render';

// Two admins edit one mapping rule: after a refused save the form shows what the next save writes.
const EXT = '/_/api/admin/ext-auth';
const P1 = { id: 1, name: 'idp-one', provider_type: 'oidc', enabled: true, priority: 0, display_name: 'IdP One', client_id: 'cid', client_secret: '****', issuer_url: 'https://idp.example', scopes: 'openid email', extra_config: {}, created_at: '', updated_at: '', version: 'p1' };
const R1 = { id: 7, provider_id: 1, priority: 0, match_type: 'email_glob', match_field: 'email', match_value: '*@co.com', group_id: 3, created_at: '', version: 'r1' };
const G1 = { id: 3, name: 'g1', description: '', permissions: [], member_ids: [], created_at: '', version: 'g1' };
const G2 = { id: 4, name: 'g2', description: '', permissions: [], member_ids: [], created_at: '', version: 'g2' };

let http: ReturnType<typeof mockFetch>;
let rule: Record<string, unknown>;
let serial = 0;

beforeEach(() => {
  http = mockFetch();
  serial = 0;
  rule = { ...R1 };
  http.on('GET', `${EXT}/providers`, json([P1]));
  http.on('GET', `${EXT}/mappings`, () => json([rule]));
  http.on('GET', `${EXT}/identities`, json([]));
  http.on('GET', '/_/api/admin/groups', json([G1, G2]));
  http.on('GET', '/_/api/admin/users', json([]));
  http.on('GET', '/_/api/admin/buckets', json({ buckets: [] }));
  http.on('GET', '/_/api/admin/config', json({ iam_mode: 'gui', env_overrides: [], oauth_callback_url: 'https://proxy.example/cb' }));
  http.on('PUT', `${EXT}/mappings/7`, (req) => () => {
    if (req.headers['if-match'] !== `"${String(rule.version)}"`) return json({ error: 'stale_version', message: 'changed' }, 409);
    rule = { ...rule, ...(req.body as object), version: `rv${++serial}` };
    return json(rule);
  });
});

const other = (change: object) => {
  rule = { ...rule, ...change, version: `rx${++serial}` };
};

async function refusedEdit(change: object) {
  const user = userEvent.setup();
  renderWithQuery(
    <RouterProvider navigate={vi.fn()}>
      <ToastProvider>
        <ExternalAuthView onSessionExpired={vi.fn()} />
      </ToastProvider>
    </RouterProvider>,
  );
  await user.click(await screen.findByRole('button', { name: 'Email pattern *@co.com Menu' }));
  await user.click(within(await screen.findByRole('menu')).getByRole('menuitem', { name: 'Edit Rule…' }));
  const dialog = await screen.findByRole('dialog');
  const value = within(dialog).getByRole('textbox', { name: 'Value' });
  await user.clear(value);
  await user.type(value, 'mine.org');
  other(change);
  await user.click(within(dialog).getByRole('button', { name: 'Save Rule' }));
  await waitFor(() => expect(dialog.textContent).toMatch(/nothing was saved/));
  return { user, dialog };
}

const select = (dialog: HTMLElement, name: string) => within(dialog).getByRole('combobox', { name }) as HTMLSelectElement;
const chosen = (dialog: HTMLElement, name: string) => select(dialog, name).selectedOptions[0]?.textContent;

test('the other admin changes the Group: the form shows their group, the line names only their change, and the tick writes their group with my value', async () => {
  const { user, dialog } = await refusedEdit({ group_id: 4 });
  expect(dialog.textContent).toMatch(/Their change stays: Group id/);
  expect(dialog.textContent).not.toMatch(/You both changed/);
  expect(chosen(dialog, 'Group')).toBe('g2');
  expect(within(dialog).getByRole('textbox', { name: 'Value' })).toHaveValue('mine.org');
  expect(within(dialog).queryByRole('checkbox', { name: 'Replace Group id' })).toBeNull();
  expect(within(dialog).queryByRole('checkbox', { name: /Match value/ })).toBeNull();
  // One unit: their group with my value is a combination neither chose, so Save waits for a named tick.
  expect(within(dialog).getByRole('button', { name: 'Save Rule' })).toBeDisabled();
  await user.click(within(dialog).getByRole('checkbox', { name: 'Save with their Group id' }));
  await user.click(within(dialog).getByRole('button', { name: 'Save Rule' }));
  await waitFor(() => expect(rule).toMatchObject({ match_value: 'mine.org', group_id: 4 }));
});

test('the other admin sets All providers: the form shows it and the tick never writes the old provider', async () => {
  const { user, dialog } = await refusedEdit({ provider_id: null });
  expect(dialog.textContent).toMatch(/Their change stays: Provider id/);
  expect(dialog.textContent).not.toMatch(/You both changed/);
  expect(chosen(dialog, 'Provider')).toBe('All providers');
  await user.click(within(dialog).getByRole('checkbox', { name: 'Save with their Provider id' }));
  await user.click(within(dialog).getByRole('button', { name: 'Save Rule' }));
  await waitFor(() => expect(rule).toMatchObject({ match_value: 'mine.org', provider_id: null, group_id: 3 }));
});

test('after the refusal I choose the old group myself: the form shows it, and the save writes it with no other value of mine lost', async () => {
  const { user, dialog } = await refusedEdit({ group_id: 4 });
  await user.selectOptions(select(dialog, 'Group'), 'g1');
  await waitFor(() => expect(within(dialog).queryByRole('checkbox', { name: 'Save with their Group id' })).toBeNull());
  await user.click(within(dialog).getByRole('button', { name: 'Save Rule' }));
  await waitFor(() => expect(rule).toMatchObject({ match_value: 'mine.org', group_id: 3 }));
});
