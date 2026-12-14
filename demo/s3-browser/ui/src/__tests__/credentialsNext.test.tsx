import { screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { RouterProvider } from 'react-aria-components';
import { beforeEach, expect, test, vi } from 'vitest';
import { ToastProvider } from '../kit/Toast';
import { CredentialsView } from '../next/CredentialsPage';
import { json, mockFetch } from '../test/fetchMock';
import { renderWithQuery } from '../test/render';

const SECTION = '/_/api/admin/config/section/access';
let http: ReturnType<typeof mockFetch>;

const versioned = (body: unknown, etag = '"v1"') => () => new Response(JSON.stringify(body), { status: 200, headers: { 'content-type': 'application/json', etag } });
const config = (over: Record<string, unknown> = {}) => json({ iam_mode: 'gui', auth_enabled: true, access_key_id: 'AKBOOT', env_overrides: [], ...over });

beforeEach(() => {
  http = mockFetch();
  http.on('GET', SECTION, versioned({ iam_users: [{ name: 'alice' }] }));
  http.on('GET', '/_/api/admin/config', config());
  http.on('POST', `${SECTION}/validate`, json({ ok: true, warnings: ['declarative IAM preview: 1 user to delete'], requires_restart: false }));
  http.on('PUT', SECTION, json({ ok: true, warnings: [], requires_restart: false }));
});

const view = () =>
  renderWithQuery(
    <RouterProvider navigate={vi.fn()}>
      <ToastProvider>
        <CredentialsView onSessionExpired={vi.fn()} />
      </ToastProvider>
    </RouterProvider>,
  );

test('the page shows the mode, the key ID and a masked secret; the secret value is never in the page', async () => {
  view();
  expect(await screen.findByText('GUI-managed')).toBeInTheDocument();
  expect(screen.getByRole('heading', { level: 1, name: 'Credentials & Mode' })).toBeInTheDocument();
  expect(screen.getByText('AKBOOT')).toBeInTheDocument();
  expect(screen.getByText('Stored, never shown')).toBeInTheDocument();
  expect(screen.getByRole('button', { name: 'Remove Credentials…' })).toBeInTheDocument();
});

test('Change IAM Mode: Continue runs the dry run, the review says the effect and the server preview, the verb sends If-Match', async () => {
  const user = userEvent.setup();
  view();
  await user.click(await screen.findByRole('button', { name: 'Change IAM Mode…' }));
  const dialog = await screen.findByRole('dialog', { name: 'Change IAM Mode' });
  expect(within(dialog).getByRole('button', { name: 'Continue' })).toBeDisabled();
  await user.click(within(dialog).getByRole('radio', { name: /^Declarative/ }));
  await user.click(within(dialog).getByRole('button', { name: 'Continue' }));
  const verb = await within(dialog).findByRole('button', { name: 'Switch to Declarative' });
  expect(http.callsTo('POST', `${SECTION}/validate`)[0].body).toEqual({ iam_mode: 'declarative' });
  expect(http.callsTo('PUT', SECTION)).toHaveLength(0);
  expect(dialog).toHaveAccessibleDescription(/also the user you signed in as/);
  expect(within(dialog).getByText('declarative IAM preview: 1 user to delete')).toBeInTheDocument();
  await user.click(verb);
  await waitFor(() => expect(http.callsTo('PUT', SECTION)).toHaveLength(1));
  const put = http.callsTo('PUT', SECTION)[0];
  expect(put.body).toEqual({ iam_mode: 'declarative' });
  expect(put.headers['if-match']).toBe('"v1"');
  expect(await screen.findByText('Declarative IAM mode on')).toBeInTheDocument();
  expect(screen.queryByRole('dialog')).toBeNull();
});

test('declarative is not offered while the YAML declares no users or groups', async () => {
  http.on('GET', SECTION, versioned({}));
  const user = userEvent.setup();
  view();
  await user.click(await screen.findByRole('button', { name: 'Change IAM Mode…' }));
  expect(within(await screen.findByRole('dialog')).getByRole('radio', { name: /^Declarative/ })).toBeDisabled();
});

test('auto-detect after open access sends authentication: null (absent would keep open access)', async () => {
  http.on('GET', SECTION, versioned({ authentication: 'none' }));
  http.on('GET', '/_/api/admin/config', config({ auth_enabled: false }));
  const user = userEvent.setup();
  view();
  expect(await screen.findByText('Anyone who can reach the proxy can read and write')).toBeInTheDocument();
  await user.click(screen.getByRole('button', { name: 'Change Authentication Mode…' }));
  const dialog = await screen.findByRole('dialog', { name: 'Change Authentication Mode' });
  await user.click(within(dialog).getByRole('radio', { name: /^Auto-detect/ }));
  await user.click(within(dialog).getByRole('button', { name: 'Continue' }));
  await user.click(await within(dialog).findByRole('button', { name: 'Use Auto-Detect' }));
  await waitFor(() => expect(http.callsTo('PUT', SECTION)).toHaveLength(1));
  expect(JSON.stringify(http.callsTo('PUT', SECTION)[0].body)).toBe('{"authentication":null}');
});

test('a change made elsewhere (409): the dialog goes back to the form, says so, and claims nothing', async () => {
  http.on('PUT', SECTION, json({ error: 'stale' }, 409));
  const user = userEvent.setup();
  view();
  await user.click(await screen.findByRole('button', { name: 'Change Authentication Mode…' }));
  const dialog = await screen.findByRole('dialog');
  await user.click(within(dialog).getByRole('radio', { name: /^Open access/ }));
  await user.click(within(dialog).getByRole('button', { name: 'Continue' }));
  await user.click(await within(dialog).findByRole('button', { name: 'Turn On Open Access' }));
  expect(await within(dialog).findByRole('alert')).toHaveTextContent(/changed in another tab or by another admin\. Nothing is applied/);
  expect(within(dialog).getByRole('radio', { name: /^Open access/ })).toBeChecked();
  expect(screen.queryByText('Open access on')).toBeNull();
});

test('an env variable that sets the mode: no change offered, and the caption names the variable', async () => {
  http.on('GET', '/_/api/admin/config', config({ env_overrides: [{ env: 'DGP_AUTHENTICATION', yaml_path: 'access.authentication', secret: false, value: 'none' }] }));
  view();
  const button = await screen.findByRole('button', { name: 'Change Authentication Mode…' });
  expect(button).toBeDisabled();
  expect(button).toHaveAccessibleDescription(/DGP_AUTHENTICATION/);
  expect(screen.getByText('Open access')).toBeInTheDocument();
});

test('bootstrap credentials: a new key ID waits for its secret; the review names the refused key; the secret is sent once, in the body', async () => {
  const user = userEvent.setup();
  view();
  await user.click(await screen.findByRole('button', { name: 'Change Credentials…' }));
  const dialog = await screen.findByRole('dialog', { name: 'Change Bootstrap Credentials' });
  const cont = within(dialog).getByRole('button', { name: 'Continue' });
  // The same key ID and an empty secret change nothing.
  expect(cont).toBeDisabled();
  const key = within(dialog).getByRole('textbox', { name: 'Access Key ID' });
  await user.clear(key);
  await user.type(key, 'AKNEW');
  expect(cont).toBeDisabled();
  await user.type(within(dialog).getByLabelText('Secret Access Key'), 'n3w-s3cret');
  await user.click(cont);
  const save = await within(dialog).findByRole('button', { name: 'Save Credentials' });
  expect(dialog).toHaveAccessibleDescription(/S3 clients that sign with AKBOOT are refused after the change/);
  await user.click(save);
  await waitFor(() => expect(http.callsTo('PUT', SECTION)).toHaveLength(1));
  expect(http.callsTo('PUT', SECTION)[0].body).toEqual({ access_key_id: 'AKNEW', secret_access_key: 'n3w-s3cret' });
  expect(http.calls.every((c) => !c.path.includes('n3w-s3cret'))).toBe(true);
  expect(document.body.textContent).not.toContain('n3w-s3cret');
});

test('Remove Credentials asks with the key, then shows the server warning in the banner', async () => {
  http.on('DELETE', '/_/api/admin/config/bootstrap-credentials', json({ removed: true, warnings: ["the removed access key id is also IAM user 'legacy-admin'"] }));
  const user = userEvent.setup();
  view();
  await user.click(await screen.findByRole('button', { name: 'Remove Credentials…' }));
  const ask = await screen.findByRole('alertdialog', { name: 'Remove Bootstrap Credentials?' });
  expect(ask).toHaveTextContent('S3 clients that sign with AKBOOT are refused from now on');
  await user.click(within(ask).getByRole('button', { name: 'Remove Credentials' }));
  expect(await screen.findByText("the removed access key id is also IAM user 'legacy-admin'")).toBeInTheDocument();
});

test('Change Admin Password: the effect is said in the dialog; a refusal stays in it; a change closes it', async () => {
  http.on('PUT', '/_/api/admin/password', json({ ok: false, error: 'Current password is incorrect' }, 403));
  const user = userEvent.setup();
  view();
  await user.click(await screen.findByRole('button', { name: 'Change Admin Password…' }));
  const dialog = await screen.findByRole('dialog', { name: 'Change Admin Password' });
  expect(dialog).toHaveAccessibleDescription(/Every other session that signed in with the admin password ends\. You stay signed in/);
  const change = within(dialog).getByRole('button', { name: 'Change Password' });
  await user.type(within(dialog).getByLabelText('Current Password'), 'old-password-1');
  await user.type(within(dialog).getByLabelText('New Password'), 'short');
  expect(change).toBeDisabled();
  await user.type(within(dialog).getByLabelText('New Password'), '-but-long-now');
  await user.click(change);
  expect(await within(dialog).findByRole('alert')).toHaveTextContent('Current password is incorrect');
  http.on('PUT', '/_/api/admin/password', json({ ok: true }));
  await user.click(change);
  expect(await screen.findByText('Admin password changed')).toBeInTheDocument();
  expect(screen.queryByRole('dialog')).toBeNull();
  expect(http.callsTo('PUT', '/_/api/admin/password')[1].body).toEqual({ current_password: 'old-password-1', new_password: 'short-but-long-now' });
});

test('an apply that the server refuses after a passed dry run (the no-authentication rule) stays in the dialog with the reason', async () => {
  http.on('GET', SECTION, versioned({ authentication: 'none' }));
  http.on('PUT', SECTION, json({ ok: false, error: 'this change leaves the proxy without authentication: create an IAM user or set a bootstrap pair first' }, 400));
  const user = userEvent.setup();
  view();
  await user.click(await screen.findByRole('button', { name: 'Change Authentication Mode…' }));
  const dialog = await screen.findByRole('dialog');
  await user.click(within(dialog).getByRole('radio', { name: /^Auto-detect/ }));
  await user.click(within(dialog).getByRole('button', { name: 'Continue' }));
  await user.click(await within(dialog).findByRole('button', { name: 'Use Auto-Detect' }));
  expect(await within(dialog).findByRole('alert')).toHaveTextContent(/leaves the proxy without authentication/);
  expect(screen.queryByText('Auto-detect on')).toBeNull();
});
