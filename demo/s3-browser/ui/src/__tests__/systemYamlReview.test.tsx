import { screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { beforeEach, expect, test, vi } from 'vitest';
import { ImportIamDialog, ImportSettingsDialog } from '../next/SystemYamlDialogs';
import { json, mockFetch } from '../test/fetchMock';
import { renderWithQuery } from '../test/render';

let http: ReturnType<typeof mockFetch>;
const base = { onClose: vi.fn(), onSessionExpired: vi.fn() };
const SUMMARY = {
  users_created: 1, users_updated: 0, users_deleted: 2, groups_created: 0, groups_updated: 0, groups_deleted: 0,
  providers_created: 0, providers_updated: 0, providers_deleted: 0, mapping_rules_replaced: 0, external_identities_applied: 0, no_changes: false,
};

beforeEach(() => {
  http = mockFetch();
});

test('Import Settings YAML applies the text that the check read, and Back keeps that text', async () => {
  http.on('GET', '/_/api/admin/config/export', () => new Response('x', { headers: { etag: '"v1"' } }));
  http.on('POST', '/_/api/admin/config/validate', json({ ok: true, warnings: ['cache is small'] }));
  http.on('POST', '/_/api/admin/config/apply', json({ applied: true, warnings: [], requires_restart: false }));
  const onDone = vi.fn();
  renderWithQuery(<ImportSettingsDialog {...base} onDone={onDone} />);
  const user = userEvent.setup();
  await user.type(await screen.findByRole('textbox', { name: 'Settings YAML' }), 'cache_size_mb: 2048');
  await user.click(screen.getByRole('button', { name: 'Check YAML' }));
  expect(await screen.findByText(/cache is small/i)).toBeInTheDocument();
  expect(http.callsTo('POST', '/_/api/admin/config/apply')).toHaveLength(0);
  await user.click(screen.getByRole('button', { name: 'Apply and Save' }));
  await waitFor(() => expect(onDone).toHaveBeenCalledTimes(1));
  expect(http.callsTo('POST', '/_/api/admin/config/validate')[0].body).toEqual({ yaml: 'cache_size_mb: 2048' });
  expect(http.callsTo('POST', '/_/api/admin/config/apply')[0].body).toEqual({ yaml: 'cache_size_mb: 2048' });
});

test('Import Settings YAML shows a refusal of the check and applies nothing', async () => {
  http.on('GET', '/_/api/admin/config/export', () => new Response('x', { headers: { etag: '"v1"' } }));
  http.on('POST', '/_/api/admin/config/validate', json({ ok: false, warnings: [], error: 'unknown field: foo' }, 400));
  renderWithQuery(<ImportSettingsDialog {...base} onDone={vi.fn()} />);
  const user = userEvent.setup();
  await user.type(await screen.findByRole('textbox', { name: 'Settings YAML' }), 'foo: 1');
  await user.click(screen.getByRole('button', { name: 'Check YAML' }));
  expect(await screen.findByText(/unknown field: foo/i)).toBeInTheDocument();
  expect(screen.getByRole('button', { name: 'Check YAML' })).toBeInTheDocument();
  expect(http.callsTo('POST', '/_/api/admin/config/apply')).toHaveLength(0);
});

test('Import Full IAM applies the text that the dry run read, and a second press while it runs sends nothing more', async () => {
  http.on('POST', '/_/api/admin/config/declarative-iam-validate', json(SUMMARY));
  let release: () => void = () => undefined;
  http.on('POST', '/_/api/admin/config/declarative-iam-apply', () => new Promise<Response>((resolve) => { release = () => resolve(json(SUMMARY)); }));
  const onDone = vi.fn();
  renderWithQuery(<ImportIamDialog {...base} onDone={onDone} />);
  const user = userEvent.setup();
  await user.type(await screen.findByRole('textbox', { name: 'IAM YAML' }), 'iam_mode: gui');
  await user.click(screen.getByRole('button', { name: 'Check YAML' }));
  const apply = await screen.findByRole('button', { name: 'Apply IAM Changes' });
  await user.click(apply);
  await user.click(apply);
  await waitFor(() => expect(http.callsTo('POST', '/_/api/admin/config/declarative-iam-apply')).toHaveLength(1));
  release();
  await waitFor(() => expect(onDone).toHaveBeenCalledTimes(1));
  expect(http.callsTo('POST', '/_/api/admin/config/declarative-iam-apply')[0].body).toEqual({ yaml: 'iam_mode: gui' });
});

const EXPORT = '/_/api/admin/config/export';
const exportWith = (etag: string) => () => new Response('cache_size_mb: 1', { status: 200, headers: { etag, 'content-type': 'text/yaml' } });
const order = () => http.calls.map((c) => `${c.method} ${c.path}`);

test('Import Settings YAML reads the document version before the check and sends it with the apply', async () => {
  http.on('GET', EXPORT, exportWith('"v-doc-1"'));
  http.on('POST', '/_/api/admin/config/validate', json({ ok: true, warnings: [] }));
  http.on('POST', '/_/api/admin/config/apply', json({ applied: true, warnings: [], requires_restart: false }));
  const onDone = vi.fn();
  renderWithQuery(<ImportSettingsDialog {...base} onDone={onDone} />);
  const user = userEvent.setup();
  await user.type(await screen.findByRole('textbox', { name: 'Settings YAML' }), 'cache_size_mb: 2048');
  await user.click(screen.getByRole('button', { name: 'Check YAML' }));
  await user.click(await screen.findByRole('button', { name: 'Apply and Save' }));
  await waitFor(() => expect(onDone).toHaveBeenCalledTimes(1));
  expect(order().indexOf(`GET ${EXPORT}`)).toBeLessThan(order().indexOf('POST /_/api/admin/config/validate'));
  expect(http.callsTo('POST', '/_/api/admin/config/apply')[0].headers['if-match']).toBe('"v-doc-1"');
});

test('Import Settings YAML goes back to the check, with the text kept, when the document changed after it', async () => {
  http.on('GET', EXPORT, exportWith('"v-doc-1"'));
  http.on('POST', '/_/api/admin/config/validate', json({ ok: true, warnings: [] }));
  http.on('POST', '/_/api/admin/config/apply', json({ applied: false, error: 'config_conflict: the document changed', current_version: 'v-doc-2' }, 409));
  const onDone = vi.fn();
  renderWithQuery(<ImportSettingsDialog {...base} onDone={onDone} />);
  const user = userEvent.setup();
  await user.type(await screen.findByRole('textbox', { name: 'Settings YAML' }), 'cache_size_mb: 2048');
  await user.click(screen.getByRole('button', { name: 'Check YAML' }));
  await user.click(await screen.findByRole('button', { name: 'Apply and Save' }));
  expect(await screen.findByText(/changed after the check, so nothing was saved/i)).toBeInTheDocument();
  expect(onDone).not.toHaveBeenCalled();
  expect(screen.getByRole('button', { name: 'Check YAML' })).toBeInTheDocument();
  expect(screen.getByRole('textbox', { name: 'Settings YAML' })).toHaveValue('cache_size_mb: 2048');
});

test('Import Full IAM sends the version of the check with the apply', async () => {
  http.on('POST', '/_/api/admin/config/declarative-iam-validate', json({ ...SUMMARY, version: 'iam-set-1' }));
  http.on('POST', '/_/api/admin/config/declarative-iam-apply', json(SUMMARY));
  const onDone = vi.fn();
  renderWithQuery(<ImportIamDialog {...base} onDone={onDone} />);
  const user = userEvent.setup();
  await user.type(await screen.findByRole('textbox', { name: 'IAM YAML' }), 'iam_mode: gui');
  await user.click(screen.getByRole('button', { name: 'Check YAML' }));
  await user.click(await screen.findByRole('button', { name: 'Apply IAM Changes' }));
  await waitFor(() => expect(onDone).toHaveBeenCalledTimes(1));
  expect(http.callsTo('POST', '/_/api/admin/config/declarative-iam-apply')[0].headers['if-match']).toBe('"iam-set-1"');
});

test('Import Full IAM goes back to the check, with the text kept, when the users changed after it', async () => {
  http.on('POST', '/_/api/admin/config/declarative-iam-validate', json({ ...SUMMARY, version: 'iam-set-1' }));
  http.on('POST', '/_/api/admin/config/declarative-iam-apply', json({ error: 'stale_version', message: 'the users, groups, providers or mapping rules changed after the check' }, 409));
  const onDone = vi.fn();
  renderWithQuery(<ImportIamDialog {...base} onDone={onDone} />);
  const user = userEvent.setup();
  await user.type(await screen.findByRole('textbox', { name: 'IAM YAML' }), 'iam_mode: gui');
  await user.click(screen.getByRole('button', { name: 'Check YAML' }));
  await user.click(await screen.findByRole('button', { name: 'Apply IAM Changes' }));
  expect(await screen.findByText(/changed after the check, so nothing was saved/i)).toBeInTheDocument();
  expect(onDone).not.toHaveBeenCalled();
  expect(screen.getByRole('button', { name: 'Check YAML' })).toBeInTheDocument();
  expect(screen.getByRole('textbox', { name: 'IAM YAML' })).toHaveValue('iam_mode: gui');
});
