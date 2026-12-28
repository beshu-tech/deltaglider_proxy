// R21-1: a refusal that turns encryption off is plain text on every surface, and the import dialogs confirm each subject on its own tick.
import { fireEvent, screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import { applyConfigYaml, putSection, validateConfigYaml, validateSection, type EncryptionDowngrade } from '../adminApi';
import { YamlImportExportModal } from '../components/YamlImportExportModal';
import { downgradeSentence, downgradeText } from '../encryptionDowngrade';
import { ImportSettingsDialog } from '../next/SystemYamlDialogs';
import { NextStorageConfirmHost } from '../next/StorageConfirmHost';
import { StorageConfirmHost } from '../components/StorageConfirmHost';
import { json, mockFetch } from '../test/fetchMock';
import { sectionRead } from '../test/sectionRead';
import { renderWithQuery } from '../test/render';

const HEADER = 'x-dgp-confirm-encryption-downgrade';
const RAW = "config refused: this change makes bucket 'db-archive' store new objects in plaintext (it encrypted with aes256-gcm-proxy before). A downgrade needs an explicit confirmation: send the change again with the header `X-DGP-Confirm-Encryption-Downgrade: db-archive` (`config apply --confirm-encryption-downgrade db-archive`)";
const BUCKET: EncryptionDowngrade = { subject: 'db-archive', kind: 'bucket', name: 'db-archive', before: 'aes256-gcm-proxy' };
const BACKEND: EncryptionDowngrade = { subject: 'backend:local-disk', kind: 'backend', name: 'local-disk', before: 'aes256-gcm-proxy' };
const ROUTE: EncryptionDowngrade = { subject: 'route:default', kind: 'default_route', before: 'aes256-gcm-proxy' };
const ALL = [BUCKET, BACKEND, ROUTE];

let http: ReturnType<typeof mockFetch>;
beforeEach(() => {
  http = mockFetch();
  http.on('GET', '/_/api/admin/config/export', () => new Response('x', { headers: { etag: '"v1"' } }));
});
afterEach(() => vi.unstubAllGlobals());

test('the sentence of every kind of subject says what turns off, with no header and no flag', () => {
  expect(downgradeSentence(BUCKET)).toBe('New objects in bucket db-archive will be stored without encryption.');
  expect(downgradeSentence(BACKEND)).toBe('New objects in every bucket on backend local-disk that has no encryption of its own will be stored without encryption.');
  expect(downgradeSentence(ROUTE)).toBe('New objects in every bucket that no setting names will be stored without encryption.');
  expect(downgradeText(ALL, [])).not.toMatch(/X-DGP|--confirm|header|`/i);
});

// The class: every API call that can carry the refusal answers the plain text and the list, never the raw server text.
const SURFACES: Array<[string, () => Promise<{ error?: string; encryption_downgrades?: EncryptionDowngrade[] }>, string, string, number]> = [
  ['validateConfigYaml', () => validateConfigYaml('a: 1'), 'POST', '/_/api/admin/config/validate', 422],
  ['applyConfigYaml', () => applyConfigYaml('a: 1'), 'POST', '/_/api/admin/config/apply', 422],
  ['validateSection', async () => validateSection('storage', {}, await sectionRead(http, 'storage', {}, '"v1"')), 'POST', '/_/api/admin/config/section/storage/validate', 422],
  ['putSection', async () => putSection('storage', {}, await sectionRead(http, 'storage', {}, '"v1"')), 'PUT', '/_/api/admin/config/section/storage', 422],
];
test.each(SURFACES)('%s answers a refused downgrade as plain text and a list', async (_name, call, method, path, status) => {
  http.on(method, path, json({ ok: false, applied: false, error: RAW, encryption_downgrades: ALL }, status));
  const res = await call();
  expect(res.error).toBe(downgradeText(ALL, []));
  expect(res.error).not.toMatch(/X-DGP|--confirm/);
  expect(res.encryption_downgrades).toEqual(ALL);
});

const base = { onClose: vi.fn(), onSessionExpired: vi.fn() };
const YAML = 'storage:\n  buckets:\n    db-archive: {}';

/** What the server judges: the refusal lists the subjects that the header does not name. */
function judge(subjects: EncryptionDowngrade[], onOk: () => Response) {
  return (req: { headers: Record<string, string> }) => () => {
    const named = (req.headers[HEADER] ?? '').split(',');
    const open = subjects.filter((s) => !named.includes(s.subject));
    return open.length === 0 ? onOk() : json({ ok: false, applied: false, warnings: [], error: RAW, encryption_downgrades: open }, 422);
  };
}

test('next: each subject needs its own tick; the confirm sends the same YAML with exactly the ticked subjects; the server judges again', async () => {
  const subjects = [BUCKET, BACKEND];
  http.on('POST', '/_/api/admin/config/validate', judge(subjects, () => json({ ok: true, warnings: [] })));
  http.on('POST', '/_/api/admin/config/apply', judge(subjects, () => json({ applied: true, warnings: [], requires_restart: false })));
  const onDone = vi.fn();
  // The confirm host is mounted: the dialog's own ticks stay the only ask.
  renderWithQuery(<><ImportSettingsDialog {...base} onDone={onDone} /><NextStorageConfirmHost /></>);
  const user = userEvent.setup();
  fireEvent.change(await screen.findByRole('textbox', { name: 'Settings YAML' }), { target: { value: YAML } });
  await user.click(screen.getByRole('button', { name: 'Check YAML' }));

  // The refusal is plain sentences with a tick each; the raw text is not on screen.
  await screen.findByText('New objects in bucket db-archive will be stored without encryption');
  expect(screen.getByText(/New objects in every bucket on backend local-disk/)).toBeInTheDocument();
  expect(document.body.textContent).not.toMatch(/X-DGP|--confirm-encryption/);
  expect(http.callsTo('POST', '/_/api/admin/config/validate')[0].headers[HEADER]).toBeUndefined();
  const confirm = screen.getByRole('button', { name: 'Confirm and Check Again' });
  expect(confirm).toBeDisabled();

  // Enter on a tick does not run the confirm.
  const bucketTick = screen.getByRole('checkbox', { name: /bucket db-archive/ });
  await user.click(bucketTick);
  expect(confirm).toBeEnabled();
  bucketTick.focus();
  await user.keyboard('{Enter}');
  expect(http.callsTo('POST', '/_/api/admin/config/validate')).toHaveLength(1);

  // One tick: the request names that subject only; the server refuses the other and its answer shows.
  await user.click(confirm);
  await waitFor(() => expect(http.callsTo('POST', '/_/api/admin/config/validate')).toHaveLength(2));
  const second = http.callsTo('POST', '/_/api/admin/config/validate')[1];
  expect(second.headers[HEADER]).toBe('db-archive');
  expect(second.body).toEqual({ yaml: YAML });
  expect(await screen.findByRole('checkbox', { name: /backend local-disk/ })).not.toBeChecked();
  expect(screen.getByRole('checkbox', { name: /bucket db-archive/ })).toBeChecked();

  // Both ticked: the check passes; the apply carries the same list and the same text.
  await user.click(screen.getByRole('checkbox', { name: /backend local-disk/ }));
  await user.click(screen.getByRole('button', { name: 'Confirm and Check Again' }));
  expect(http.callsTo('POST', '/_/api/admin/config/validate')[2].headers[HEADER]).toBe('db-archive,backend:local-disk');
  await user.click(await screen.findByRole('button', { name: 'Apply and Save' }));
  await waitFor(() => expect(onDone).toHaveBeenCalledTimes(1));
  const apply = http.callsTo('POST', '/_/api/admin/config/apply')[0];
  expect(apply.headers[HEADER]).toBe('db-archive,backend:local-disk');
  expect(apply.body).toEqual({ yaml: YAML });
  expect(screen.queryByRole('alertdialog', { name: 'Apply the Change?' })).toBeNull();
});

test('next: a change of the text clears the ticks, and an untouched tick sends nothing', async () => {
  http.on('POST', '/_/api/admin/config/validate', judge([BUCKET], () => json({ ok: true, warnings: [] })));
  renderWithQuery(<ImportSettingsDialog {...base} onDone={vi.fn()} />);
  const user = userEvent.setup();
  const box = await screen.findByRole('textbox', { name: 'Settings YAML' });
  fireEvent.change(box, { target: { value: YAML } });
  await user.click(screen.getByRole('button', { name: 'Check YAML' }));
  await user.click(await screen.findByRole('checkbox', { name: /bucket db-archive/ }));
  fireEvent.change(box, { target: { value: `${YAML}\n` } });
  expect(screen.queryByRole('checkbox')).toBeNull();
  expect(screen.getByRole('button', { name: 'Check YAML' })).toBeInTheDocument();
  await user.click(screen.getByRole('button', { name: 'Check YAML' }));
  expect(http.callsTo('POST', '/_/api/admin/config/validate')[1].headers[HEADER]).toBeUndefined();
});

test('classic: the same tick, the same header, the same apply', async () => {
  const subjects = [BUCKET, BACKEND];
  http.on('POST', '/_/api/admin/config/validate', judge(subjects, () => json({ ok: true, warnings: [] })));
  http.on('POST', '/_/api/admin/config/apply', judge(subjects, () => json({ applied: true, persisted: true, warnings: [], requires_restart: false })));
  renderWithQuery(<><YamlImportExportModal open mode="import" onClose={() => {}} /><StorageConfirmHost /></>);
  const user = userEvent.setup();
  fireEvent.change(await screen.findByRole('textbox', { name: 'YAML to import' }), { target: { value: YAML } });
  await user.click(screen.getByRole('button', { name: 'Validate' }));
  await screen.findByText('New objects in bucket db-archive will be stored without encryption.');
  expect(document.body.textContent).not.toMatch(/X-DGP|--confirm-encryption/);
  expect(screen.queryByText('Validation error')).toBeNull();
  // The confirm host is mounted and asks nothing: the dialog's own ticks are the one ask.
  expect(screen.queryByRole('dialog', { name: 'Encryption turns off' })).toBeNull();
  const confirm = screen.getByRole('button', { name: 'Confirm and Validate Again' });
  expect(confirm).toBeDisabled();
  await user.click(screen.getByRole('checkbox', { name: /bucket db-archive/ }));
  await user.click(confirm);
  await waitFor(() => expect(http.callsTo('POST', '/_/api/admin/config/validate')).toHaveLength(2));
  expect(http.callsTo('POST', '/_/api/admin/config/validate')[1].headers[HEADER]).toBe('db-archive');
  await user.click(await screen.findByRole('checkbox', { name: /backend local-disk/ }));
  await user.click(screen.getByRole('button', { name: 'Confirm and Validate Again' }));
  await screen.findByText('YAML is valid');
  await user.click(screen.getByRole('button', { name: 'Apply and Persist' }));
  await screen.findByText('Config applied');
  const apply = http.callsTo('POST', '/_/api/admin/config/apply')[0];
  expect(apply.headers[HEADER]).toBe('db-archive,backend:local-disk');
  expect(apply.body).toEqual({ yaml: YAML });
});
