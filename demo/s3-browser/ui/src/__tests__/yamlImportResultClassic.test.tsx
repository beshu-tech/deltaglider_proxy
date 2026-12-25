// R24-2: the classic import dialogs show the result of an applied import (saved, restart, warnings) and refresh the page only when they close.
import { fireEvent, screen } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { useState } from 'react';
import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import { FullIamYamlModal } from '../components/FullIamYamlModal';
import { YamlImportExportModal } from '../components/YamlImportExportModal';
import { json, mockFetch } from '../test/fetchMock';
import { renderWithQuery } from '../test/render';

const closeButton = () => screen.getAllByRole('button', { name: 'Close' }).find((b) => b.textContent === 'Close')!;

let http: ReturnType<typeof mockFetch>;
beforeEach(() => {
  http = mockFetch();
  http.on('GET', '/_/api/admin/config/export', () => new Response('x', { headers: { etag: '"v1"' } }));
});
afterEach(() => vi.unstubAllGlobals());

/** The page's way: the dialog closes by `onClose`, and `onApplied` reloads. */
function Page({ onApplied, kind }: { onApplied: () => void; kind: 'settings' | 'iam' }) {
  const [open, setOpen] = useState(true);
  return kind === 'settings'
    ? <YamlImportExportModal open={open} mode="import" onClose={() => setOpen(false)} onApplied={onApplied} />
    : <FullIamYamlModal open={open} mode="import" onClose={() => setOpen(false)} onApplied={onApplied} />;
}

test('settings YAML: the result, restart and warnings show first; the refresh runs on Close', async () => {
  http.on('POST', '/_/api/admin/config/validate', () => json({ ok: true, warnings: [] }));
  http.on('POST', '/_/api/admin/config/apply', () => json({ applied: true, persisted: true, requires_restart: true, warnings: ["bucket 'a' now maps to backend 'b'"] }));
  const onApplied = vi.fn();
  renderWithQuery(<Page kind="settings" onApplied={onApplied} />);
  const user = userEvent.setup();
  fireEvent.change(await screen.findByRole('textbox', { name: 'YAML to import' }), { target: { value: 'advanced:\n  cache_size_mb: 1' } });
  await user.click(screen.getByRole('button', { name: 'Validate' }));
  await user.click(await screen.findByRole('button', { name: 'Apply and Persist' }));
  expect(await screen.findByText('Config applied')).toBeInTheDocument();
  expect(screen.getByText('persisted to disk')).toBeInTheDocument();
  expect(screen.getByText('restart required for some fields')).toBeInTheDocument();
  expect(screen.getByText(/now maps to backend 'b'/)).toBeInTheDocument();
  expect(onApplied).not.toHaveBeenCalled();
  await user.click(closeButton());
  await vi.waitFor(() => expect(onApplied).toHaveBeenCalledTimes(1));
});

test('settings YAML: a dialog closed with no apply does not refresh', async () => {
  const onApplied = vi.fn();
  renderWithQuery(<Page kind="settings" onApplied={onApplied} />);
  await screen.findByRole('textbox', { name: 'YAML to import' });
  await userEvent.setup().click(closeButton());
  await new Promise((r) => setTimeout(r, 50));
  expect(onApplied).not.toHaveBeenCalled();
});

test('full IAM YAML: the result shows first; the refresh runs on Close', async () => {
  const summary = { users_created: 1, users_updated: 0, users_deleted: 0, groups_created: 0, groups_updated: 0, groups_deleted: 0, providers_created: 0, providers_updated: 0, providers_deleted: 0, mapping_rules_replaced: 0, external_identities_applied: 0, no_changes: false, version: 'v1' };
  http.on('POST', '/_/api/admin/config/declarative-iam-validate', () => json(summary));
  http.on('POST', '/_/api/admin/config/declarative-iam-apply', () => json(summary));
  const onApplied = vi.fn();
  renderWithQuery(<Page kind="iam" onApplied={onApplied} />);
  const user = userEvent.setup();
  fireEvent.change(await screen.findByRole('textbox', { name: 'IAM YAML to import' }), { target: { value: 'access:\n  iam_mode: declarative' } });
  await user.click(screen.getByRole('button', { name: /Validate/ }));
  await user.click(await screen.findByRole('button', { name: /Apply/ }));
  expect(await screen.findByText('IAM import applied')).toBeInTheDocument();
  expect(onApplied).not.toHaveBeenCalled();
  await user.click(closeButton());
  await vi.waitFor(() => expect(onApplied).toHaveBeenCalledTimes(1));
});
