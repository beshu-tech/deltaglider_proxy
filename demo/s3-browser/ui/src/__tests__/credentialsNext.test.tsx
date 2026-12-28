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
  http.on('GET', '/_/api/admin/users', json([]));
  http.on('GET', '/_/api/whoami', json({ mode: 'bootstrap', user: null, auth_method: 'bootstrap' }));
});

const iamUser = (name: string, access_key_id: string) => ({ id: 1, name, access_key_id, enabled: true, created_at: '', permissions: [] });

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

test('the Admin Password caption ends its sentence (R9-4)', async () => {
  view();
  const caption = (await screen.findByText(/Reset a lost password with the CLI flag/)).closest('p');
  expect(caption?.textContent).toMatch(/--set-bootstrap-password; the IAM database stays readable$/);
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
  expect(dialog).toHaveAccessibleDescription(/users, groups, providers and mapping rules that it does not list are deleted/);
  expect(dialog).not.toHaveAccessibleDescription(/signed in as/);
  expect(within(dialog).getByText('Declarative IAM preview: 1 user to delete.')).toBeInTheDocument();
  await user.click(verb);
  await waitFor(() => expect(http.callsTo('PUT', SECTION)).toHaveLength(1));
  const put = http.callsTo('PUT', SECTION)[0];
  expect(put.body).toEqual({ iam_mode: 'declarative' });
  expect(put.headers['if-match']).toBe('"v1"');
  expect(await screen.findByText('Declarative IAM mode on')).toBeInTheDocument();
  expect(screen.queryByRole('dialog')).toBeNull();
});

test('Change IAM Mode: a press while the check runs changes neither the verb nor the patch that is applied', async () => {
  let release!: () => void;
  const gate = new Promise<void>((resolve) => {
    release = resolve;
  });
  http.on('POST', `${SECTION}/validate`, async () => {
    await gate;
    return json({ ok: true, warnings: [], requires_restart: false });
  });
  const user = userEvent.setup();
  view();
  await user.click(await screen.findByRole('button', { name: 'Change IAM Mode…' }));
  const dialog = await screen.findByRole('dialog', { name: 'Change IAM Mode' });
  await user.click(within(dialog).getByRole('radio', { name: /^Declarative/ }));
  await user.click(within(dialog).getByRole('button', { name: 'Continue' }));
  expect(dialog.querySelector('.kit-adialog__fields')).toHaveAttribute('inert');
  await user.click(within(dialog).getByRole('radio', { name: /^GUI/ }));
  release();
  await user.click(await within(dialog).findByRole('button', { name: 'Switch to Declarative' }));
  await waitFor(() => expect(http.callsTo('PUT', SECTION)).toHaveLength(1));
  expect(http.callsTo('PUT', SECTION)[0].body).toEqual({ iam_mode: 'declarative' });
  expect(await screen.findByText('Declarative IAM mode on')).toBeInTheDocument();
});

test('Change IAM Mode for a user session names that user among the ones the switch can delete', async () => {
  http.on('GET', '/_/api/whoami', json({ mode: 'iam', user: { name: 'dana', access_key_id: 'AKDANA', is_admin: true }, auth_method: 'iam' }));
  const user = userEvent.setup();
  view();
  await user.click(await screen.findByRole('button', { name: 'Change IAM Mode…' }));
  const dialog = await screen.findByRole('dialog', { name: 'Change IAM Mode' });
  await user.click(within(dialog).getByRole('radio', { name: /^Declarative/ }));
  await user.click(within(dialog).getByRole('button', { name: 'Continue' }));
  await within(dialog).findByRole('button', { name: 'Switch to Declarative' });
  expect(dialog).toHaveAccessibleDescription(/If it does not list dana, the user you signed in as, that user is deleted too/);
});

test('the Signing row counts IAM users: no pair and IAM users is Required, not Off', async () => {
  http.on('GET', '/_/api/admin/config', config({ auth_enabled: false, access_key_id: null }));
  http.on('GET', '/_/api/admin/users', json([iamUser('alice', 'AKALICE')]));
  view();
  expect(await screen.findByText('Required')).toBeInTheDocument();
  expect(screen.getByText(/^1 IAM user exists, so every S3 request must be signed/)).toBeInTheDocument();
  expect(screen.queryByText(/Anyone who can reach/)).toBeNull();
});

test('open access with a bootstrap pair: the review says signing stays required, and the toast does not say open access is on', async () => {
  const user = userEvent.setup();
  view();
  await user.click(await screen.findByRole('button', { name: 'Change Authentication Mode…' }));
  const dialog = await screen.findByRole('dialog');
  await user.click(within(dialog).getByRole('radio', { name: /^Open access/ }));
  await user.click(within(dialog).getByRole('button', { name: 'Continue' }));
  const verb = await within(dialog).findByRole('button', { name: 'Turn On Open Access' });
  expect(dialog).toHaveAccessibleDescription(/^Nothing changes now: signing stays required while IAM users or bootstrap credentials exist/);
  await user.click(verb);
  expect(await screen.findByText('Open access set. Signing stays required while credentials exist')).toBeInTheDocument();
  expect(screen.queryByText('Open access on')).toBeNull();
});

test('Remove Credentials under open access with no IAM user says the proxy then opens to everyone', async () => {
  http.on('GET', SECTION, versioned({ authentication: 'none' }));
  const user = userEvent.setup();
  view();
  await user.click(await screen.findByRole('button', { name: 'Remove Credentials…' }));
  const ask = await screen.findByRole('alertdialog', { name: 'Remove Bootstrap Credentials?' });
  expect(ask).toHaveTextContent('Open access is set and no IAM user exists, so after this the proxy checks no S3 request. Anyone who can reach it can read, write and delete every object, and create and delete buckets');
});

test('with IAM users, the bootstrap texts name the IAM user that carries the key ID and say it keeps signing', async () => {
  http.on('GET', '/_/api/admin/users', json([iamUser('legacy-admin', 'AKBOOT'), iamUser('alice', 'AKALICE')]));
  const user = userEvent.setup();
  view();
  await user.click(await screen.findByRole('button', { name: 'Remove Credentials…' }));
  const ask = await screen.findByRole('alertdialog', { name: 'Remove Bootstrap Credentials?' });
  expect(ask).toHaveTextContent(/The bootstrap key ID AKBOOT belongs to the IAM user legacy-admin, so no S3 client changes now\. The user keeps signing/);
  await user.click(within(ask).getByRole('button', { name: 'Cancel' }));
  await user.click(screen.getByRole('button', { name: 'Change Credentials…' }));
  const dialog = await screen.findByRole('dialog', { name: 'Change Bootstrap Credentials' });
  await user.type(within(dialog).getByLabelText('Secret Access Key'), 'n3w-s3cret');
  await user.click(within(dialog).getByRole('button', { name: 'Continue' }));
  await within(dialog).findByRole('button', { name: 'Save Credentials' });
  expect(dialog).toHaveAccessibleDescription(/This change does not update that user: it keeps signing until someone deletes it or rotates its key on the Users page/);
  expect(dialog).not.toHaveAccessibleDescription(/refused/);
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
  http.on('GET', '/_/api/admin/config', config({ auth_enabled: false, access_key_id: null }));
  const user = userEvent.setup();
  view();
  expect(await screen.findByText('Anyone who can reach the proxy can read, write and delete every object, and create and delete buckets')).toBeInTheDocument();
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
  expect(ask).toHaveTextContent('No IAM user exists, so after this the proxy refuses every S3 request');
  await user.click(within(ask).getByRole('button', { name: 'Remove Credentials' }));
  expect(await screen.findByText("The removed access key id is also IAM user 'legacy-admin'")).toBeInTheDocument();
});

test('Change Admin Password: the effect is said in the dialog; a refusal stays in it; a change closes it', async () => {
  http.on('PUT', '/_/api/admin/password', json({ ok: false, error: 'Current password is incorrect' }, 403));
  const user = userEvent.setup();
  view();
  await user.click(await screen.findByRole('button', { name: 'Change Admin Password…' }));
  const dialog = await screen.findByRole('dialog', { name: 'Change Admin Password' });
  expect(dialog).toHaveAccessibleDescription(/Every other session that signed in with the admin password ends\. You stay signed in/);
  expect(dialog).not.toHaveAccessibleDescription(/other proxy instances/);
  expect(within(dialog).getByLabelText('Current Password')).toHaveAttribute('autocomplete', 'current-password');
  expect(within(dialog).getByLabelText('New Password')).toHaveAttribute('autocomplete', 'new-password');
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

test('Change Admin Password with a config sync bucket says the other instances keep their sessions', async () => {
  http.on('GET', '/_/api/admin/config', config({ config_sync_bucket: 'sync' }));
  const user = userEvent.setup();
  view();
  await user.click(await screen.findByRole('button', { name: 'Change Admin Password…' }));
  expect(await screen.findByRole('dialog', { name: 'Change Admin Password' })).toHaveAccessibleDescription(/Sessions on the other proxy instances stay until they expire/);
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

test('a dry run that the server refuses with 422 (the no-authentication rule) shows the reason, keeps focus in the dialog and leaves Continue usable', async () => {
  http.on('GET', SECTION, versioned({ authentication: 'none' }));
  const reason = "Section 'access' refused (no state changed): this change leaves the proxy without authentication: no IAM user remains. Create an IAM user or set a bootstrap pair first";
  http.on('POST', `${SECTION}/validate`, json({ ok: false, error: reason, warnings: [] }, 422));
  const user = userEvent.setup();
  view();
  await user.click(await screen.findByRole('button', { name: 'Change Authentication Mode…' }));
  const dialog = await screen.findByRole('dialog');
  await user.click(within(dialog).getByRole('radio', { name: /^Auto-detect/ }));
  await user.click(within(dialog).getByRole('button', { name: 'Continue' }));
  expect(await within(dialog).findByRole('alert')).toHaveTextContent(/leaves the proxy without authentication: no IAM user remains/);
  expect(within(dialog).queryByRole('button', { name: 'Use Auto-Detect' })).toBeNull();
  expect(within(dialog).getByRole('button', { name: 'Continue' })).toBeEnabled();
  expect(dialog).toContainElement(document.activeElement as HTMLElement);
  expect(http.callsTo('PUT', SECTION)).toHaveLength(0);
});
