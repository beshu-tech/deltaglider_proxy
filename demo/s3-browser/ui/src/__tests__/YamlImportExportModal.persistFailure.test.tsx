/**
 * A document apply (`POST /config/apply`) that works in memory but cannot
 * write a read-only config file answers 500 with `applied: true`,
 * `persisted: false` and `persist_error`. The import modal says that the
 * change is lost at the next restart, not a generic error.
 */
import { fireEvent, screen } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, expect, test, vi } from 'vitest';
import { YamlImportExportModal } from '../components/YamlImportExportModal';
import { json, mockFetch } from '../test/fetchMock';
import { renderWithQuery } from '../test/render';

afterEach(() => vi.unstubAllGlobals());

test('a document apply that did not persist says the change is lost at restart', async () => {
  const http = mockFetch();
  http.on('GET', '/_/api/admin/config/export', () => new Response('x', { headers: { etag: '"v1"' } }));
  http.on('POST', '/_/api/admin/config/validate', json({ ok: true, warnings: [] }));
  http.on('POST', '/_/api/admin/config/apply', json({
    applied: true,
    persisted: false,
    requires_restart: false,
    warnings: ['Applied in memory but FAILED to persist'],
    persist_error: '/etc/deltaglider_proxy/config.yaml: Read-only file system (os error 30)',
  }, 500));
  const user = userEvent.setup();
  renderWithQuery(<YamlImportExportModal open mode="import" onClose={() => {}} />);
  fireEvent.change(screen.getByRole('textbox', { name: 'YAML to import' }), { target: { value: 'advanced:\n  cache_size_mb: 2048\n' } });
  await user.click(screen.getByRole('button', { name: 'Validate' }));
  await user.click(await screen.findByRole('button', { name: 'Apply and Persist' }));
  expect(
    await screen.findByText(/Applied to the running proxy, but the config file is read-only, so this change is lost at the next restart\. Export the YAML and update your deployment\./),
  ).toBeInTheDocument();
});

// S11-2: no result of an apply shows the path of the config file on the server.
test.each([
  ['saved', { applied: true, persisted: true, persisted_path: '/home/op/cfg.yaml', requires_restart: false, warnings: [] }, 200],
  ['not saved', { applied: true, persisted: false, requires_restart: false, warnings: [], persist_error: '/home/op/cfg.yaml: No space left on device (os error 28)' }, 500],
] as const)('a document apply that is %s shows no server path', async (_name, body, status) => {
  const http = mockFetch();
  http.on('GET', '/_/api/admin/config/export', () => new Response('x', { headers: { etag: '"v1"' } }));
  http.on('POST', '/_/api/admin/config/validate', json({ ok: true, warnings: [] }));
  http.on('POST', '/_/api/admin/config/apply', json(body, status));
  const user = userEvent.setup();
  renderWithQuery(<YamlImportExportModal open mode="import" onClose={() => {}} />);
  fireEvent.change(screen.getByRole('textbox', { name: 'YAML to import' }), { target: { value: 'advanced:\n  cache_size_mb: 2048\n' } });
  await user.click(screen.getByRole('button', { name: 'Validate' }));
  await user.click(await screen.findByRole('button', { name: 'Apply and Persist' }));
  await screen.findByText(/persisted to disk|could not be written/);
  expect(document.body.textContent).not.toContain('/home/op');
});

// C8: the modal opens with focus in the YAML box, not on the close button.
test.each(['import', 'export'] as const)('the %s modal focuses the YAML box on open', async (mode) => {
  const http = mockFetch();
  http.on('GET', '/_/api/admin/config/export', new Response('storage: {}\n', { status: 200, headers: { 'content-type': 'text/yaml' } }));
  renderWithQuery(<YamlImportExportModal open mode={mode} onClose={() => {}} />);
  const box = await screen.findByRole('textbox', { name: mode === 'import' ? 'YAML to import' : 'Exported YAML' });
  await vi.waitFor(() => expect(document.activeElement).toBe(box));
});

test('the classic import sends the version it read before the check, and a changed document asks for a new check', async () => {
  const http = mockFetch();
  http.on('GET', '/_/api/admin/config/export', () => new Response('x', { headers: { etag: '"v-doc-1"' } }));
  http.on('POST', '/_/api/admin/config/validate', json({ ok: true, warnings: [] }));
  http.on('POST', '/_/api/admin/config/apply', json({ applied: false, error: 'config_conflict: the document changed', current_version: 'v-doc-2' }, 409));
  const user = userEvent.setup();
  renderWithQuery(<YamlImportExportModal open mode="import" onClose={() => {}} />);
  fireEvent.change(screen.getByRole('textbox', { name: 'YAML to import' }), { target: { value: 'advanced:\n  cache_size_mb: 2048\n' } });
  await user.click(screen.getByRole('button', { name: 'Validate' }));
  await user.click(await screen.findByRole('button', { name: 'Apply and Persist' }));
  expect(await screen.findByText(/changed after the check, so nothing was saved/i)).toBeInTheDocument();
  expect(http.callsTo('POST', '/_/api/admin/config/apply')[0].headers['if-match']).toBe('"v-doc-1"');
  expect(screen.getByRole('button', { name: 'Validate' })).toBeInTheDocument();
});
