/**
 * Explore finding 11: the Credentials page showed an empty access key
 * field while a bootstrap key was configured (the section GET redacts it),
 * and its help said "to remove them, clear both fields", which the server
 * reads as "keep". The field now shows the configured key id, and removal
 * is an explicit action.
 */
import { screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import CredentialsModePanel from '../components/CredentialsModePanel';
import { removeBootstrapText, signingState } from '../next/credentialsView';
import { json, mockFetch } from '../test/fetchMock';
import { renderWithQuery } from '../test/render';

let http: ReturnType<typeof mockFetch>;
beforeEach(() => {
  http = mockFetch();
  http.on('GET', '/_/api/admin/config/section/access', json({ iam_mode: 'gui' }));
  http.on('GET', '/_/api/admin/config', json({ access_key_id: 'AKIA-BOOTSTRAP', auth_enabled: true, env_overrides: [] }));
  http.on('GET', '/_/api/admin/users', json([]));
});
afterEach(() => vi.unstubAllGlobals());

test('the access key field shows the configured bootstrap access key id', async () => {
  renderWithQuery(<CredentialsModePanel />);
  await waitFor(() => expect(screen.getByPlaceholderText('AKIAIOSFODNN7EXAMPLE')).toHaveValue('AKIA-BOOTSTRAP'));
  expect(screen.queryByText(/clear both fields/)).toBeNull();
});

test('a refusal (409: no IAM users yet) shows the server reason', async () => {
  http.on(
    'DELETE',
    '/_/api/admin/config/bootstrap-credentials',
    json({ error: 'no IAM users exist: removing the bootstrap SigV4 pair would leave the proxy without authentication' }, 409),
  );
  const user = userEvent.setup();
  renderWithQuery(<CredentialsModePanel />);
  await user.click(await screen.findByRole('button', { name: 'Remove bootstrap credentials' }));
  await user.click(within(await screen.findByRole('dialog')).getByRole('button', { name: 'Remove' }));
  expect(await screen.findByText(/no IAM users exist/)).toBeInTheDocument();
});

test('"Remove bootstrap credentials" asks, then calls the removal endpoint', async () => {
  http.on(
    'DELETE',
    '/_/api/admin/config/bootstrap-credentials',
    json({ removed: true, warnings: ["the removed access key id is also IAM user 'legacy-admin'"] }),
  );
  const user = userEvent.setup();
  renderWithQuery(<CredentialsModePanel />);
  await user.click(await screen.findByRole('button', { name: 'Remove bootstrap credentials' }));
  const dialog = await screen.findByRole('dialog');
  await user.click(within(dialog).getByRole('button', { name: 'Remove' }));
  await waitFor(() => expect(http.callsTo('DELETE', '/_/api/admin/config/bootstrap-credentials')).toHaveLength(1));
  // The server's warning (the same key still signs as an IAM user) is shown.
  expect(await screen.findByText(/also IAM user 'legacy-admin'/)).toBeInTheDocument();
});

/**
 * F47 (epic #146): the removal changes the `access` section on the server,
 * so the editor's version (ETag) is stale after it. The next Apply sent the
 * old `If-Match`, got 409 and showed a false "changed in another tab"
 * dialog. The panel re-reads the section after the removal (`rebase`).
 */
test('after the removal the editor reads the section again, so its version is current', async () => {
  let version = 1;
  http.on('GET', '/_/api/admin/config/section/access', () =>
    new Response(JSON.stringify({ iam_mode: 'gui' }), {
      status: 200,
      headers: { 'content-type': 'application/json', etag: `"v${version}"` },
    }),
  );
  http.on('DELETE', '/_/api/admin/config/bootstrap-credentials', () => {
    version = 2;
    return json({ removed: true, warnings: [] });
  });
  const user = userEvent.setup();
  renderWithQuery(<CredentialsModePanel />);
  await user.click(await screen.findByRole('button', { name: 'Remove bootstrap credentials' }));
  await user.click(within(await screen.findByRole('dialog')).getByRole('button', { name: 'Remove' }));
  await waitFor(() => expect(http.callsTo('DELETE', '/_/api/admin/config/bootstrap-credentials')).toHaveLength(1));
  await waitFor(() => expect(http.callsTo('GET', '/_/api/admin/config/section/access')).toHaveLength(2));
});

const iam = [{ name: 'dana', access_key_id: 'AKIA-DANA' }];

test('the removal asks with the text of the new page: no IAM user means every S3 request is refused', async () => {
  const user = userEvent.setup();
  renderWithQuery(<CredentialsModePanel />);
  await user.click(await screen.findByRole('button', { name: 'Remove bootstrap credentials' }));
  const dialog = await screen.findByRole('dialog');
  const ask = `${removeBootstrapText({ pair: 'AKIA-BOOTSTRAP', authMode: 'auto', iamUsers: [] })}.`;
  expect(within(dialog).getByText(ask)).toBeInTheDocument();
  expect(ask).toContain('refuses every S3 request');
  expect(dialog).not.toHaveTextContent('IAM users keep working');
});

test('with an IAM user the removal says the pair signs nothing anyway, and the Alert says who signs', async () => {
  http.on('GET', '/_/api/admin/users', json(iam.map((u) => ({ ...u, id: 1, enabled: true, permissions: [], group_ids: [], auth_source: 'local' }))));
  const user = userEvent.setup();
  renderWithQuery(<CredentialsModePanel />);
  const facts = { pair: 'AKIA-BOOTSTRAP', authMode: 'auto' as const, iamUsers: iam };
  expect(await screen.findByText(`${signingState(facts).below}.`)).toBeInTheDocument();
  await user.click(await screen.findByRole('button', { name: 'Remove bootstrap credentials' }));
  const dialog = await screen.findByRole('dialog');
  expect(within(dialog).getByText(`${removeBootstrapText(facts)}.`)).toBeInTheDocument();
  expect(dialog).toHaveTextContent('sign nothing while IAM users exist');
});

test('the access key help says who signs with the key once IAM users exist, and the Alert never says "read and write"', async () => {
  renderWithQuery(<CredentialsModePanel />);
  expect(await screen.findByText('While no IAM user exists, S3 clients sign with this key. After that, only an IAM user that carries this key ID signs with it.')).toBeInTheDocument();
  expect(screen.queryByText(/can read and write/)).toBeNull();
});

test('the Alert states what the server does now, not the unsaved choice of the mode radio', async () => {
  http.on('GET', '/_/api/admin/config', json({ access_key_id: null, auth_enabled: true, env_overrides: [] }));
  const user = userEvent.setup();
  renderWithQuery(<CredentialsModePanel />);
  const now = `${signingState({ pair: null, authMode: 'auto', iamUsers: [] }).below}.`;
  expect(await screen.findByText(now)).toBeInTheDocument();
  await user.click(screen.getByRole('radio', { name: /Open access/ }));
  expect(screen.getByRole('radio', { name: /Open access/ })).toBeChecked();
  expect(screen.getByText(now)).toBeInTheDocument();
});
