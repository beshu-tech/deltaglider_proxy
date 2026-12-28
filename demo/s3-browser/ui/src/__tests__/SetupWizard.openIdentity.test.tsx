/**
 * R43-2: a browser that held the open-mode identity ("anonymous") when the wizard ended open access
 * signs with the new admin keys, or holds no keys; it never keeps the identity that the proxy now refuses.
 */
import { screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import SetupWizard from '../components/SetupWizard';
import { disconnect, getCredentials, holdCredentials } from '../s3client';
import { json, mockFetch } from '../test/fetchMock';
import { renderWithQuery } from '../test/render';

let http: ReturnType<typeof mockFetch>;
const PATHS: Record<string, string> = {
  DGP_BE_TYPE: 'storage.backends[default].type',
  DGP_ACCESS_KEY_ID: 'access.access_key_id',
  DGP_SECRET_ACCESS_KEY: 'access.secret_access_key',
};
const env = (...names: string[]) =>
  names.map((env) => ({ env, yaml_path: PATHS[env], secret: env !== 'DGP_BE_TYPE', ...(env === 'DGP_BE_TYPE' ? { value: 'filesystem' } : {}), active: true }));

function boot(envRows: ReturnType<typeof env>) {
  http = mockFetch();
  http.on('GET', '/_/api/admin/config', json({ backends: [], default_backend: null, env_overrides: envRows }));
  for (const s of ['admission', 'access', 'storage', 'advanced']) http.on('GET', `/_/api/admin/config/section/${s}`, json({}));
  http.on('POST', '/_/api/admin/config/setup/validate', json({ applied: false, persisted: false, requires_restart: false, warnings: [], changes: [], bootstrap_keys_sign: true }));
  http.on('POST', '/_/api/admin/config/setup', json({ applied: true, persisted: true, requires_restart: false, warnings: [], bootstrap_keys_sign: true }));
  http.on('PUT', '/_/api/admin/session/s3-credentials', json({}));
  http.on('DELETE', '/_/api/admin/session/s3-credentials', json({}));
}
beforeEach(() => holdCredentials('anonymous', 'anonymous'));
afterEach(() => {
  disconnect();
  vi.unstubAllGlobals();
});

async function finish(user: ReturnType<typeof userEvent.setup>, steps: number) {
  for (let i = 0; i < steps; i++) {
    const next = await screen.findByRole('button', { name: /Next/ });
    await waitFor(() => expect(next).toBeEnabled());
    await user.click(next);
  }
  await user.click(await screen.findByRole('button', { name: /Save and start/ }));
}

test('the keys that the admin typed replace the open-mode identity', async () => {
  boot(env('DGP_BE_TYPE'));
  const user = userEvent.setup();
  renderWithQuery(<SetupWizard onComplete={() => {}} onCancel={() => {}} />);
  await user.click(await screen.findByRole('button', { name: /Next/ }));
  await user.type(await screen.findByLabelText('Data directory'), '/var/lib/dgp');
  await user.click(screen.getByRole('button', { name: /Next/ }));
  await user.type(await screen.findByLabelText('Access key ID'), 'WIZADMIN0000000001');
  await user.type(screen.getByLabelText('Secret access key'), 'r43WizardSecretNotReal12345');
  await user.type(screen.getByLabelText('Confirm secret access key'), 'r43WizardSecretNotReal12345');
  await finish(user, 2);
  await waitFor(() => expect(getCredentials().accessKeyId).toBe('WIZADMIN0000000001'));
});

test('keys that the environment sets leave no open-mode identity behind', async () => {
  boot(env('DGP_BE_TYPE', 'DGP_ACCESS_KEY_ID', 'DGP_SECRET_ACCESS_KEY'));
  const user = userEvent.setup();
  renderWithQuery(<SetupWizard onComplete={() => {}} onCancel={() => {}} />);
  await finish(user, 4);
  await waitFor(() => expect(http.callsTo('POST', '/_/api/admin/config/setup').length).toBe(1));
  await waitFor(() => expect(getCredentials().accessKeyId).toBe(''));
});

// R43-2: a change of identity empties the query cache; the re-read says "configured", and that must not hide the result of this apply.
test('the "already configured" notice does not replace the result of the apply that just ended', async () => {
  boot(env('DGP_BE_TYPE', 'DGP_ACCESS_KEY_ID', 'DGP_SECRET_ACCESS_KEY'));
  http.on('POST', '/_/api/admin/config/setup', json({ applied: true, persisted: true, requires_restart: false, warnings: ['listen_addr needs a restart'], bootstrap_keys_sign: true }));
  const user = userEvent.setup();
  const { client } = renderWithQuery(<SetupWizard onComplete={() => {}} onCancel={() => {}} />);
  await finish(user, 4);
  expect(await screen.findByText('listen_addr needs a restart')).toBeInTheDocument();
  http.on('GET', '/_/api/admin/config/section/advanced', json({ log_level: 'debug' }));
  await client.invalidateQueries();
  await waitFor(() => expect(http.callsTo('GET', '/_/api/admin/config/section/advanced').length).toBeGreaterThan(1));
  expect(screen.getByText('listen_addr needs a restart')).toBeInTheDocument();
  expect(screen.queryByText(/already configured/i)).toBeNull();
});
