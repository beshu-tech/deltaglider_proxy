import { screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { useState } from 'react';
import { RouterProvider } from 'react-aria-components';
import { beforeEach, expect, test, vi } from 'vitest';
import { ToastProvider } from '../kit/Toast';
import { SetupView } from '../next/SetupPage';
import { disconnect, getCredentials } from '../s3client';
import { json, mockFetch } from '../test/fetchMock';
import { renderWithQuery } from '../test/render';

let http: ReturnType<typeof mockFetch>;
const go = vi.fn();
const ENV = [
  { env: 'DGP_BE_TYPE', yaml_path: 'storage.backends[default].type', secret: false, value: 'filesystem', active: true },
  { env: 'DGP_ACCESS_KEY_ID', yaml_path: 'access.access_key_id', secret: true, active: true },
  { env: 'DGP_SECRET_ACCESS_KEY', yaml_path: 'access.secret_access_key', secret: true, active: true },
];

function Page() {
  const [search, setSearch] = useState('');
  return (
    <RouterProvider navigate={vi.fn()}>
      <ToastProvider>
        <SetupView
          search={search}
          navigate={(u) => {
            go(u);
            setSearch(u.includes('?') ? u.slice(u.indexOf('?')) : '');
          }}
        />
      </ToastProvider>
    </RouterProvider>
  );
}

function config(over: Record<string, unknown> = {}, sections: Record<string, unknown> = {}) {
  http.on('GET', '/_/api/admin/config', json({ backends: [], default_backend: null, env_overrides: [], ...over }));
  for (const s of ['admission', 'access', 'storage', 'advanced']) http.on('GET', `/_/api/admin/config/section/${s}`, json(sections[s] ?? {}));
  http.on('POST', '/_/api/admin/config/setup/validate', json({ applied: false, persisted: false, requires_restart: false, warnings: [], changes: [{ setting: 'access_key_id' }, { setting: 'secret_access_key' }, { setting: 'backend', backend: 'default', fields: ['path'] }], bootstrap_keys_sign: true }));
}

beforeEach(() => {
  http = mockFetch();
  go.mockClear();
});

test('the wizard has one h1 and starts on the backend step', async () => {
  config();
  renderWithQuery(<Page />);
  expect(await screen.findByRole('heading', { level: 1, name: 'Setup Wizard' })).toBeInTheDocument();
  expect(await screen.findByText('Step 1 of 5: Backend')).toBeInTheDocument();
  expect(screen.getByRole('radio', { name: /^Filesystem/ })).toBeChecked();
});

test('a configured proxy asks before it replaces the configuration', async () => {
  config({ backends: [{ name: 'default', backend_type: 'filesystem', path: '/data' }], default_backend: 'default' }, { storage: { filesystem: '/data' } });
  const user = userEvent.setup();
  renderWithQuery(<Page />);
  expect(await screen.findByRole('heading', { name: 'This proxy is already configured' })).toBeInTheDocument();
  expect(screen.getByText(/Every other setting stays as it is/)).toBeInTheDocument();
  expect(screen.queryByText(/Step 1 of 5/)).toBeNull();
  await user.click(screen.getByRole('button', { name: 'Start Over Anyway' }));
  expect(await screen.findByText('Step 1 of 5: Backend')).toBeInTheDocument();
});

test('a configuration that does not load says so and asks as well', async () => {
  http.on('GET', '/_/api/admin/config', json({ error: 'boom' }, 500));
  for (const s of ['admission', 'access', 'storage', 'advanced']) http.on('GET', `/_/api/admin/config/section/${s}`, json({}));
  renderWithQuery(<Page />);
  expect(await screen.findByRole('heading', { name: 'Could not check the current configuration' })).toBeInTheDocument();
  expect(screen.getByText(/The wizard changes only the admin access key/)).toBeInTheDocument();
});

test('a failed connection test shows its plain sentence, and Next says what is missing', async () => {
  config();
  http.on('POST', '/_/api/admin/test-s3', json({ error: 'upstream exploded' }, 502));
  const user = userEvent.setup();
  renderWithQuery(<Page />);
  await user.click(await screen.findByRole('radio', { name: /^S3-compatible/ }));
  await user.click(screen.getByRole('button', { name: 'Next' }));
  await user.type(await screen.findByRole('textbox', { name: 'Access Key ID' }), 'AKIAEXAMPLE');
  await user.type(screen.getByLabelText('Secret Access Key'), 'secret');
  await user.click(screen.getByRole('button', { name: 'Test Connection' }));
  expect(await screen.findByText(/A gateway between you and the proxy dropped the request/)).toBeInTheDocument();
  await user.click(screen.getByRole('button', { name: 'Details' }));
  expect(screen.getByText(/upstream exploded/)).toBeInTheDocument();
  await user.click(screen.getByRole('button', { name: 'Next' }));
  expect(await screen.findByText('Test the connection. Next needs a test that passes.')).toBeInTheDocument();
  expect(screen.getByText('Step 2 of 5: Configure')).toBeInTheDocument();
});

test('R20-6: a docs path in a refused connection test is a link to the real route', async () => {
  config();
  http.on('POST', '/_/api/admin/test-s3', json({ success: false, error_kind: 'endpoint', error: 'The proxy does not connect to the endpoint "https://x.nip.io". See /_/docs/reference/configuration#s3-backend.' }));
  const user = userEvent.setup();
  renderWithQuery(<Page />);
  await user.click(await screen.findByRole('radio', { name: /^S3-compatible/ }));
  await user.click(screen.getByRole('button', { name: 'Next' }));
  await user.type(await screen.findByRole('textbox', { name: 'Access Key ID' }), 'AKIAEXAMPLE');
  await user.type(screen.getByLabelText('Secret Access Key'), 'secret');
  await user.click(screen.getByRole('button', { name: 'Test Connection' }));
  const link = await screen.findByRole('link', { name: 'the S3 backend docs' });
  expect(link).toHaveAttribute('href', '/_/docs/reference-configuration#s3-backend');
});

test('R23-13: an endpoint with no scheme says so and sends no request', async () => {
  config();
  const user = userEvent.setup();
  renderWithQuery(<Page />);
  await user.click(await screen.findByRole('radio', { name: /^S3-compatible/ }));
  await user.click(screen.getByRole('button', { name: 'Next' }));
  await user.type(await screen.findByRole('textbox', { name: 'Access Key ID' }), 'AKIAEXAMPLE');
  await user.type(screen.getByLabelText('Secret Access Key'), 'secret');
  await user.type(screen.getByRole('textbox', { name: 'Endpoint URL' }), '127.0.0.1:50940');
  await user.click(screen.getByRole('button', { name: 'Test Connection' }));
  expect(await screen.findByText(/has no scheme\. Start it with https:\/\//)).toBeInTheDocument();
  expect(http.callsTo('POST', '/_/api/admin/test-s3')).toHaveLength(0);
});

test('a passed test lists the buckets, and an edit of a connection field voids it', async () => {
  config();
  http.on('POST', '/_/api/admin/test-s3', json({ success: true, buckets: ['a', 'b'] }));
  const user = userEvent.setup();
  renderWithQuery(<Page />);
  await user.click(await screen.findByRole('radio', { name: /^S3-compatible/ }));
  await user.click(screen.getByRole('button', { name: 'Next' }));
  await user.type(await screen.findByRole('textbox', { name: 'Access Key ID' }), 'AKIAEXAMPLE');
  await user.type(screen.getByLabelText('Secret Access Key'), 'secret');
  await user.click(screen.getByRole('button', { name: 'Test Connection' }));
  expect(await screen.findByText('Connected: 2 bucket(s) visible')).toBeInTheDocument();
  await user.type(screen.getByRole('textbox', { name: 'Region' }), 'x');
  expect(screen.queryByText('Connected: 2 bucket(s) visible')).toBeNull();
});

test('Next on an empty admin step marks each missing field', async () => {
  config();
  const user = userEvent.setup();
  renderWithQuery(<Page />);
  await user.click(await screen.findByRole('button', { name: 'Next' }));
  await user.click(screen.getByRole('button', { name: 'Next' }));
  expect(await screen.findByText('Enter the data directory.')).toBeInTheDocument();
  await user.type(screen.getByRole('textbox', { name: 'Data Directory' }), '/var/lib/deltaglider');
  await user.click(screen.getByRole('button', { name: 'Next' }));
  expect(await screen.findByText('Step 3 of 5: Admin')).toBeInTheDocument();
  await user.click(screen.getByRole('button', { name: 'Next' }));
  expect(await screen.findByText('Enter an access key ID.')).toBeInTheDocument();
  expect(screen.getByText('Enter a secret access key.')).toBeInTheDocument();
  expect(screen.getByRole('textbox', { name: 'Access Key ID' })).toHaveAttribute('aria-invalid', 'true');
  expect(go).toHaveBeenLastCalledWith('/_/admin/setup?ui=next&step=2');
});

test('the review shows the YAML of the answers; Save and Start applies it and opens the dashboard', async () => {
  config({ env_overrides: ENV.slice(1) });
  http.on('POST', '/_/api/admin/config/setup', json({ applied: true, persisted: true, requires_restart: false, warnings: [] }));
  const user = userEvent.setup();
  renderWithQuery(<Page />);
  await user.click(await screen.findByRole('button', { name: 'Next' }));
  await user.type(screen.getByRole('textbox', { name: 'Data Directory' }), '/srv/dg');
  const { getDirtySections } = await import('../useDirtySection');
  await waitFor(() => expect(getDirtySections().has('setup')).toBe(true));
  await user.click(screen.getByRole('button', { name: 'Next' }));
  await user.click(await screen.findByRole('button', { name: 'Next' }));
  await user.click(await screen.findByRole('button', { name: 'Next' }));
  expect(await screen.findByRole('region', { name: 'The configuration that the wizard applies' })).toHaveTextContent('filesystem: "/srv/dg"');
  // R3-06: the dashboard navigation after the apply is never asked.
  go.mockImplementation((u: string) => {
    if (u.includes('dashboard')) expect(getDirtySections().has('setup')).toBe(false);
  });
  await user.click(screen.getByRole('button', { name: 'Save and Start' }));
  await waitFor(() => expect(go).toHaveBeenLastCalledWith('/_/admin/dashboard?ui=next'));
  const sent = http.calls.filter((c) => c.method === 'POST' && c.path === '/_/api/admin/config/setup');
  expect(sent).toHaveLength(1);
  // The answers only, never a document: the server keeps every other setting.
  expect(sent[0].body).toEqual({ backend: { type: 'filesystem', path: '/srv/dg' } });
});

test('apply warnings stay on screen until the admin continues', async () => {
  config({ env_overrides: ENV });
  http.on('POST', '/_/api/admin/config/setup', json({ applied: true, persisted: true, requires_restart: false, warnings: ['bucket "releases" has no backend', 'listen_addr needs a restart'] }));
  const user = userEvent.setup();
  renderWithQuery(<Page />);
  for (let i = 0; i < 4; i++) {
    const next = await screen.findByRole('button', { name: 'Next' });
    await user.click(next);
  }
  await user.click(await screen.findByRole('button', { name: 'Save and Start' }));
  expect(await screen.findByText('bucket "releases" has no backend')).toBeInTheDocument();
  expect(screen.getByText('listen_addr needs a restart')).toBeInTheDocument();
  expect(go).not.toHaveBeenCalledWith('/_/admin/dashboard?ui=next');
  await user.click(screen.getByRole('button', { name: 'Continue' }));
  expect(go).toHaveBeenLastCalledWith('/_/admin/dashboard?ui=next');
});

test('the tab signs with the new bootstrap keys after the apply, and the warnings stay', async () => {
  config();
  http.on('POST', '/_/api/admin/config/setup', json({ applied: true, persisted: true, requires_restart: false, warnings: ['listen_addr needs a restart'] }));
  http.on('PUT', '/_/api/admin/session/s3-credentials', json({ ok: true }));
  const user = userEvent.setup();
  renderWithQuery(<Page />);
  await user.click(await screen.findByRole('button', { name: 'Next' }));
  await user.type(screen.getByRole('textbox', { name: 'Data Directory' }), '/srv/dg');
  await user.click(screen.getByRole('button', { name: 'Next' }));
  await user.type(await screen.findByRole('textbox', { name: 'Access Key ID' }), 'NEWADMIN');
  const [secret, again] = screen.getAllByLabelText(/Secret Access Key/);
  await user.type(secret, 'new-secret-1234');
  await user.type(again, 'new-secret-1234');
  for (let i = 0; i < 2; i++) await user.click(await screen.findByRole('button', { name: 'Next' }));
  await user.click(await screen.findByRole('button', { name: 'Save and Start' }));
  expect(await screen.findByText('listen_addr needs a restart')).toBeInTheDocument();
  expect(getCredentials()).toEqual({ accessKeyId: 'NEWADMIN', secretAccessKey: 'new-secret-1234' });
  disconnect();
});

test('while IAM users exist the review says so, and the tab keeps its keys after the apply', async () => {
  config();
  const iam = { applied: false, persisted: false, requires_restart: false, warnings: [], changes: [{ setting: 'access_key_id' }], bootstrap_keys_sign: false };
  http.on('POST', '/_/api/admin/config/setup/validate', json(iam));
  http.on('POST', '/_/api/admin/config/setup', json({ ...iam, applied: true, persisted: true }));
  const user = userEvent.setup();
  renderWithQuery(<Page />);
  await user.click(await screen.findByRole('button', { name: 'Next' }));
  await user.type(screen.getByRole('textbox', { name: 'Data Directory' }), '/srv/dg');
  await user.click(screen.getByRole('button', { name: 'Next' }));
  await user.type(await screen.findByRole('textbox', { name: 'Access Key ID' }), 'NEWADMIN');
  const [secret, again] = screen.getAllByLabelText(/Secret Access Key/);
  await user.type(secret, 'new-secret-1234');
  await user.type(again, 'new-secret-1234');
  for (let i = 0; i < 2; i++) await user.click(await screen.findByRole('button', { name: 'Next' }));
  expect(await screen.findByText(/IAM users exist, so S3 clients sign with their own IAM keys/)).toBeInTheDocument();
  expect(screen.queryByText('S3 clients can immediately sign with the bootstrap key you set.')).toBeNull();
  expect(screen.getByText(/It is not a complete configuration, so do not import or apply it as one/)).toBeInTheDocument();
  await user.click(screen.getByRole('button', { name: 'Save and Start' }));
  await waitFor(() => expect(go).toHaveBeenLastCalledWith('/_/admin/dashboard?ui=next'));
  expect(getCredentials().accessKeyId).not.toBe('NEWADMIN');
});

test('a refused apply says why and stays on the review', async () => {
  config({ env_overrides: ENV });
  http.on('POST', '/_/api/admin/config/setup', json({ applied: false, error: 'storage.filesystem is not a directory' }));
  const user = userEvent.setup();
  renderWithQuery(<Page />);
  for (let i = 0; i < 4; i++) await user.click(await screen.findByRole('button', { name: 'Next' }));
  await user.click(await screen.findByRole('button', { name: 'Save and Start' }));
  expect(await screen.findByRole('alert')).toHaveTextContent('storage.filesystem is not a directory');
  expect(screen.getByText('Step 5 of 5: Review')).toBeInTheDocument();
});

test('an environment answer is shown read-only and left out of the YAML', async () => {
  config({ env_overrides: ENV });
  const user = userEvent.setup();
  renderWithQuery(<Page />);
  expect(await screen.findByText(/Environment variables set this proxy's backend \(filesystem\)/)).toBeInTheDocument();
  expect(screen.getByRole('radio', { name: /^Filesystem/ })).toBeDisabled();
  await user.click(screen.getByRole('button', { name: 'Next' }));
  expect(await screen.findByRole('textbox', { name: 'Data Directory' })).toBeDisabled();
});

test('the public bucket step lowercases the name and adds it to the YAML', async () => {
  config({ env_overrides: ENV });
  const user = userEvent.setup();
  renderWithQuery(<Page />);
  for (let i = 0; i < 3; i++) await user.click(await screen.findByRole('button', { name: 'Next' }));
  await user.click(await screen.findByRole('radio', { name: /^Yes, set up one public bucket/ }));
  await user.type(screen.getByRole('textbox', { name: 'Bucket Name' }), 'Docs_X');
  expect(screen.getByRole('textbox', { name: 'Bucket Name' })).toHaveValue('docsx');
  await user.click(screen.getByRole('button', { name: 'Next' }));
  expect(await screen.findByRole('region', { name: 'The configuration that the wizard applies' })).toHaveTextContent('public: true');
});

// R3-06: the answers ask before they are dropped; a clean or saved wizard asks nothing.
test('the wizard is dirty once an answer differs from its start value, and clean again when put back', async () => {
  config();
  const { getDirtySections } = await import('../useDirtySection');
  const user = userEvent.setup();
  renderWithQuery(<Page />);
  await user.click(await screen.findByRole('radio', { name: /^Filesystem/ }));
  expect(getDirtySections().has('setup')).toBe(false);
  await user.click(screen.getByRole('radio', { name: /^S3-compatible/ }));
  await waitFor(() => expect(getDirtySections().has('setup')).toBe(true));
  const unload = new Event('beforeunload', { cancelable: true });
  window.dispatchEvent(unload);
  expect(unload.defaultPrevented).toBe(true);
  await user.click(screen.getByRole('radio', { name: /^Filesystem/ }));
  await waitFor(() => expect(getDirtySections().has('setup')).toBe(false));
});

test('R3-14: no endpoint example uses http, and the help says why', async () => {
  config();
  const user = userEvent.setup();
  renderWithQuery(<Page />);
  await user.click(await screen.findByRole('radio', { name: /^S3-compatible/ }));
  await user.click(screen.getByRole('button', { name: 'Next' }));
  expect(await screen.findByText(/unless an administrator allows it/)).toBeInTheDocument();
  for (const b of screen.getAllByRole('button', { name: /^Use / })) expect(b.getAttribute('aria-label')).not.toMatch(/Use http:/);
});

test('R3-15: a public bucket needs a name the server accepts, and Next says so', async () => {
  config({ env_overrides: ENV });
  const user = userEvent.setup();
  renderWithQuery(<Page />);
  for (let i = 0; i < 3; i++) await user.click(await screen.findByRole('button', { name: 'Next' }));
  await user.click(await screen.findByRole('radio', { name: /^Yes, set up one public bucket/ }));
  expect(screen.getByText(/does not create the bucket/)).toBeInTheDocument();
  await user.click(screen.getByRole('button', { name: 'Next' }));
  expect(await screen.findByText(/Enter the bucket name/)).toBeInTheDocument();
  expect(screen.getByText('Step 4 of 5: Public?')).toBeInTheDocument();
  await user.type(screen.getByRole('textbox', { name: 'Bucket Name' }), 'a');
  expect(await screen.findByText(/3 to 63 characters \(this one has 1\)/)).toBeInTheDocument();
  await user.click(screen.getByRole('button', { name: 'Next' }));
  expect(screen.getByText('Step 4 of 5: Public?')).toBeInTheDocument();
  await user.type(screen.getByRole('textbox', { name: 'Bucket Name' }), 'bc');
  await user.click(screen.getByRole('button', { name: 'Next' }));
  expect(await screen.findByText('Step 5 of 5: Review')).toBeInTheDocument();
});

test('the review masks the admin secret key; Copy copies what shows; Show reveals it', async () => {
  config();
  Object.defineProperty(window, 'isSecureContext', { value: true, configurable: true });
  const user = userEvent.setup();
  renderWithQuery(<Page />);
  await user.click(await screen.findByRole('button', { name: 'Next' }));
  await user.type(screen.getByRole('textbox', { name: 'Data Directory' }), '/srv/dg');
  await user.click(screen.getByRole('button', { name: 'Next' }));
  await user.type(await screen.findByRole('textbox', { name: 'Access Key ID' }), 'NEWADMIN');
  const [secret, again] = screen.getAllByLabelText(/Secret Access Key/);
  await user.type(secret, 'new-secret-1234');
  await user.type(again, 'new-secret-1234');
  for (let i = 0; i < 2; i++) await user.click(await screen.findByRole('button', { name: 'Next' }));
  const region = await screen.findByRole('region', { name: 'The configuration that the wizard applies' });
  expect(region).toHaveTextContent('NEWADMIN');
  expect(region).not.toHaveTextContent('new-secret-1234');
  await user.click(screen.getByRole('button', { name: 'Copy YAML' }));
  await waitFor(async () => expect(await navigator.clipboard.readText()).toContain('********'));
  expect(await navigator.clipboard.readText()).not.toContain('new-secret-1234');
  expect(screen.getByText(/The copy holds the secret keys only while they show/)).toBeInTheDocument();
  await user.click(screen.getByRole('button', { name: 'Show Secrets' }));
  expect(region).toHaveTextContent('new-secret-1234');
  expect(screen.getByRole('button', { name: 'Hide Secrets' })).toBeInTheDocument();
  await user.click(screen.getByRole('button', { name: 'Copy YAML' }));
  await waitFor(async () => expect(await navigator.clipboard.readText()).toContain('new-secret-1234'));
  expect(screen.getByRole('heading', { name: 'What changes' })).toBeInTheDocument();
  expect(screen.getByText('The storage backend “default”: data directory.')).toBeInTheDocument();
});

test('R3-17: focus follows the wizard: step title, first error, test result, Start Over', async () => {
  config();
  http.on('POST', '/_/api/admin/test-s3', json({ success: true, buckets: ['a'] }));
  const user = userEvent.setup();
  renderWithQuery(<Page />);
  await user.click(await screen.findByRole('radio', { name: /^S3-compatible/ }));
  await user.click(screen.getByRole('button', { name: 'Next' }));
  await waitFor(() => expect(document.activeElement).toBe(screen.getByRole('heading', { name: /Connect to your S3/ })));
  await user.type(await screen.findByRole('textbox', { name: 'Access Key ID' }), 'AKIAEXAMPLE');
  await user.type(screen.getByLabelText('Secret Access Key'), 'secret');
  await user.click(screen.getByRole('button', { name: 'Next' }));
  expect(await screen.findByText('Test the connection. Next needs a test that passes.')).toBeInTheDocument();
  await waitFor(() => expect(document.activeElement).toBe(screen.getByRole('button', { name: 'Test Connection' })));
  await user.click(screen.getByRole('button', { name: 'Test Connection' }));
  await waitFor(() => expect(document.activeElement).toBe(screen.getByText('Connected: 1 bucket(s) visible').closest('[data-wizard-focus]')));
  await user.click(screen.getByRole('button', { name: 'Next' }));
  await user.click(await screen.findByRole('button', { name: 'Next' }));
  expect(await screen.findByText('Enter an access key ID.')).toBeInTheDocument();
  await waitFor(() => expect(document.activeElement).toBe(screen.getByRole('textbox', { name: 'Access Key ID' })));
});

test('R3-17: Start Over Anyway puts focus on the step title', async () => {
  config({ backends: [{ name: 'default', backend_type: 'filesystem', path: '/data' }], default_backend: 'default' }, { storage: { filesystem: '/data' } });
  const user = userEvent.setup();
  renderWithQuery(<Page />);
  await user.click(await screen.findByRole('button', { name: 'Start Over Anyway' }));
  await waitFor(() => expect(document.activeElement).toBe(screen.getByRole('heading', { name: 'Where should data live?' })));
});
