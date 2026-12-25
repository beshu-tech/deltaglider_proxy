// R24-3: a check that answers with a tick list leaves focus in the dialog, on the first tick, in both interfaces.
import { fireEvent, screen } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import { YamlImportExportModal } from '../components/YamlImportExportModal';
import { ImportSettingsDialog } from '../next/SystemYamlDialogs';
import type { StorageChange } from '../storageChange';
import { json, mockFetch } from '../test/fetchMock';
import { renderWithQuery } from '../test/render';

const ROW: StorageChange = { class: 'bucket', subject: "bucket 'releases'", token: 'bucket:releases', covers: [], before: "backend 'hetzner-fsn1'", after: "backend 'local-disk'", confirmed: false };
const DOWN = { subject: 'bucket releases', token: 'bucket:releases', kind: 'bucket', before: 'proxy AES' };
const refusal = (body: Record<string, unknown>) => json({ ok: false, applied: false, warnings: [], error: 'refused', ...body }, 422);
const STORAGE = { storage_changes: [ROW], storage_confirm_all: 'all@d1' };

let http: ReturnType<typeof mockFetch>;
beforeEach(() => {
  http = mockFetch();
  http.on('GET', '/_/api/admin/config/export', () => new Response('x', { headers: { etag: '"v1"' } }));
});
afterEach(() => vi.unstubAllGlobals());

test.each([
  ['a storage row', STORAGE, /Bucket 'releases' now maps to/],
  ['an encryption row', { encryption_downgrades: [DOWN] }, /releases/],
])('next: after Check YAML with %s focus is on the first tick', async (_n, body, name) => {
  http.on('POST', '/_/api/admin/config/validate', () => refusal(body));
  renderWithQuery(<ImportSettingsDialog onClose={vi.fn()} onSessionExpired={vi.fn()} onDone={vi.fn()} />);
  fireEvent.change(await screen.findByRole('textbox', { name: 'Settings YAML' }), { target: { value: 'storage:\n  filesystem: /x' } });
  await userEvent.setup().click(screen.getByRole('button', { name: 'Check YAML' }));
  const tick = await screen.findByRole('checkbox', { name });
  await vi.waitFor(() => expect(document.activeElement).toBe(tick), { timeout: 5000 });
});

test.each([
  ['a storage row', STORAGE, /Bucket 'releases' now maps to/],
  ['an encryption row', { encryption_downgrades: [DOWN] }, /releases/],
])('classic: after Validate with %s focus is on the first tick', async (_n, body, name) => {
  http.on('POST', '/_/api/admin/config/validate', () => refusal(body));
  renderWithQuery(<YamlImportExportModal open mode="import" onClose={() => {}} />);
  fireEvent.change(await screen.findByRole('textbox', { name: 'YAML to import' }), { target: { value: 'storage:\n  filesystem: /x' } });
  await userEvent.setup().click(screen.getByRole('button', { name: 'Validate' }));
  const tick = await screen.findByRole('checkbox', { name });
  await vi.waitFor(() => expect(document.activeElement).toBe(tick), { timeout: 5000 });
});
