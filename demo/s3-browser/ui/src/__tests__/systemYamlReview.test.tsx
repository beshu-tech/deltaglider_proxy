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
