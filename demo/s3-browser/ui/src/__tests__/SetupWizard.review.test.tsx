// The classic wizard: the Review preview masks the secret key, and the public bucket needs a valid name.
import { screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import SetupWizard from '../components/SetupWizard';
import { json, mockFetch } from '../test/fetchMock';
import { renderWithQuery } from '../test/render';

let http: ReturnType<typeof mockFetch>;
beforeEach(() => {
  http = mockFetch();
  http.on('GET', '/_/api/admin/config', json({ backends: [], default_backend: null, env_overrides: [] }));
  for (const s of ['admission', 'access', 'storage', 'advanced']) http.on('GET', `/_/api/admin/config/section/${s}`, json({}));
  http.on('POST', '/_/api/admin/config/setup/validate', json({ applied: false, persisted: false, requires_restart: false, warnings: [], changes: ['access.access_key_id', 'access.secret_access_key', 'storage.backends[default].path'] }));
  Object.defineProperty(window, 'isSecureContext', { value: true, configurable: true });
});
afterEach(() => vi.unstubAllGlobals());

async function toAdminStep(user: ReturnType<typeof userEvent.setup>) {
  renderWithQuery(<SetupWizard onComplete={() => {}} onCancel={() => {}} />);
  await user.click(await screen.findByRole('button', { name: /Next/ }));
  await user.type(screen.getByRole('textbox', { name: 'Data directory' }), '/srv/dg');
  await user.click(screen.getByRole('button', { name: /Next/ }));
  await user.type(await screen.findByRole('textbox', { name: 'Access key ID' }), 'NEWADMIN');
  await user.type(screen.getByLabelText('Secret access key'), 'new-secret-1234');
  await user.type(screen.getByLabelText('Confirm secret access key'), 'new-secret-1234');
}

test('the review masks the admin secret key; Copy copies what shows; Show reveals it', async () => {
  const user = userEvent.setup();
  await toAdminStep(user);
  await user.click(screen.getByRole('button', { name: /Next/ }));
  await user.click(await screen.findByRole('button', { name: /Next/ }));
  const yaml = await screen.findByLabelText('The configuration that the wizard applies');
  expect(yaml).toHaveTextContent('NEWADMIN');
  expect(yaml).not.toHaveTextContent('new-secret-1234');
  await user.click(screen.getByRole('button', { name: 'Copy' }));
  await waitFor(async () => expect(await navigator.clipboard.readText()).toContain('********'));
  expect(await navigator.clipboard.readText()).not.toContain('new-secret-1234');
  expect(screen.getByText(/The copy holds the secret keys only while they show/)).toBeInTheDocument();
  await user.click(screen.getByRole('button', { name: 'Show secrets' }));
  expect(yaml).toHaveTextContent('new-secret-1234');
  expect(screen.getByRole('button', { name: 'Hide secrets' })).toBeInTheDocument();
  await user.click(screen.getByRole('button', { name: /^Cop/ }));
  await waitFor(async () => expect(await navigator.clipboard.readText()).toContain('new-secret-1234'));
});

test('the review lists what the apply changes, from the server dry run of the answers', async () => {
  const user = userEvent.setup();
  await toAdminStep(user);
  await user.click(screen.getByRole('button', { name: /Next/ }));
  await user.click(await screen.findByRole('button', { name: /Next/ }));
  const list = await screen.findByRole('list', { name: 'What changes' });
  expect(list).toHaveTextContent('The admin access key ID.');
  expect(list).toHaveTextContent('The storage backend “default”: data directory.');
  const dry = http.callsTo('POST', '/_/api/admin/config/setup/validate');
  expect(dry[dry.length - 1]?.body).toEqual({ access_key_id: 'NEWADMIN', secret_access_key: 'new-secret-1234', backend: { type: 'filesystem', path: '/srv/dg' } });
});

test('a public bucket needs a name the server accepts', async () => {
  const user = userEvent.setup();
  await toAdminStep(user);
  await user.click(screen.getByRole('button', { name: /Next/ }));
  await user.click(await screen.findByText(/Yes, set up one public bucket/));
  await user.click(screen.getByRole('button', { name: /Next/ }));
  expect(await screen.findByText(/Enter the bucket name/)).toBeInTheDocument();
  expect(screen.getByText('Step 4 of 5')).toBeInTheDocument();
  await user.type(screen.getByRole('textbox', { name: 'Bucket name' }), 'a');
  expect(await screen.findByText(/this one has 1/)).toBeInTheDocument();
  await user.click(screen.getByRole('button', { name: /Next/ }));
  expect(screen.getByText('Step 4 of 5')).toBeInTheDocument();
  await user.type(screen.getByRole('textbox', { name: 'Bucket name' }), 'bc');
  await user.click(screen.getByRole('button', { name: /Next/ }));
  expect(await screen.findByText('Step 5 of 5')).toBeInTheDocument();
});

test('R3-17: a new step puts focus on its title; Next with errors goes to the first error', async () => {
  const user = userEvent.setup();
  renderWithQuery(<SetupWizard onComplete={() => {}} onCancel={() => {}} />);
  await user.click(await screen.findByRole('button', { name: /Next/ }));
  await waitFor(() => expect(document.activeElement).toBe(screen.getByRole('heading', { name: 'Pick a data directory' })));
  await user.click(screen.getByRole('button', { name: /Next/ }));
  await waitFor(() => expect(document.activeElement).toBe(screen.getByRole('textbox', { name: 'Data directory' })));
});
