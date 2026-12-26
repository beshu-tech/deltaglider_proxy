// Encryption changes of a backend and of a bucket on the new interface: every choice, gate, review, refusal and request of the classic flow.
import { screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { RouterProvider } from 'react-aria-components';
import { afterEach, beforeEach, describe, expect, test, vi } from 'vitest';
import type { BackendInfo } from '../adminApi';
import { ToastProvider } from '../kit/Toast';
import { describeBucketEncryption } from '../bucketEncryption';
import { BackendEncryptionDialog, BucketEncryptionDialog } from '../next/EncryptionDialogs';
import { bucketKeyEff, eff, inheritedAesEff } from '../test/encryption';
import { json, mockFetch } from '../test/fetchMock';
import { renderWithQuery } from '../test/render';
import { wholeText } from '../test/wholeText';
import { NextStorageConfirmHost } from '../next/StorageConfirmHost';

const SECTION = '/_/api/admin/config/section/storage';
let http: ReturnType<typeof mockFetch>;
const onClose = vi.fn();
const applied = vi.fn();
const expired = vi.fn();

const sectionGet = (backends: object[] = [{ name: 'hetzner-fsn1', type: 's3', endpoint: 'https://fsn1.example', allow_local: true }, { name: 'aws-dr', type: 's3' }]) =>
  new Response(JSON.stringify({ backends }), { status: 200, headers: { 'content-type': 'application/json', etag: '"v7"' } });

const backend = (over: Partial<BackendInfo> = {}): BackendInfo => ({
  name: 'hetzner-fsn1', backend_type: 's3', path: null, endpoint: null, region: null, force_path_style: null, has_credentials: true,
  encryption: { mode: 'none', has_key: false, shim_active: false }, capability: { verdict: 'cas-verified', via: 'probe' }, ...over,
});

const mount = (ui: React.ReactElement) => renderWithQuery(<RouterProvider navigate={vi.fn()}><ToastProvider>{ui}</ToastProvider></RouterProvider>);
const validates = () => http.callsTo('POST', `${SECTION}/validate`);
const puts = () => http.callsTo('PUT', SECTION);

beforeEach(() => {
  [onClose, applied, expired].forEach((f) => f.mockReset());
  http = mockFetch();
  http.on('GET', SECTION, () => sectionGet());
  http.on('GET', '/_/api/admin/backends', json({ default_backend: 'hetzner-fsn1', backends: [] }));
  http.on('GET', '/_/api/admin/buckets', json({ buckets: [] }));
});
afterEach(() => vi.unstubAllGlobals());

const plan = (over: object = {}) => json({ ok: true, diff: { storage: { 'backends': { before: [{ name: 'hetzner-fsn1' }], after: [{ name: 'hetzner-fsn1', encryption: { mode: 'x' } }] } } }, ...over });

/** The server's view of the bucket, as the review reads it. */
const serveBucket = (e: ReturnType<typeof eff>) => http.on('GET', '/_/api/admin/buckets', json({ buckets: [{ name: 'releases', effective_encryption: e }] }));

function backendDialog(b: BackendInfo = backend(), intent: 'change' | 'rotate' = 'change') {
  http.on('GET', '/_/api/admin/backends', json({ default_backend: 'hetzner-fsn1', backends: [b] }));
  return mount(<BackendEncryptionDialog backend={b} intent={intent} onClose={onClose} onApplied={applied} onSessionExpired={expired} />);
}

describe('Backend: the choices and their gates', () => {
  test('it offers the four modes; the mode in use is not offered again', async () => {
    backendDialog();
    expect(screen.getByRole('radio', { name: /No Encryption/ })).toBeDisabled();
    expect(screen.getByText('In use')).toBeInTheDocument();
    expect(screen.getByRole('radio', { name: /Proxy Encryption/ })).not.toBeChecked();
    expect(screen.getByRole('radio', { name: /AWS KMS/ })).toBeEnabled();
    expect(screen.getByRole('radio', { name: /S3-Managed/ })).toBeEnabled();
  });

  test('without atomic writes the proxy mode is off, with the reason and Check Again', async () => {
    backendDialog(backend({ capability: { verdict: 'non-cas' }, proxy_unavailable: 'Encryption with a proxy key is not available on backend hetzner-fsn1' }));
    expect(screen.getByRole('radio', { name: /Proxy Encryption/ })).toBeDisabled();
    expect(screen.getByText(/Needs atomic writes, which hetzner-fsn1 does not support/)).toBeInTheDocument();
    expect(screen.getByText(/Encryption with a proxy key is not available on backend hetzner-fsn1/)).toBeInTheDocument();
    expect(screen.getByRole('button', { name: 'Check Again' })).toBeInTheDocument();
  });

  test('an unverified backend says so, and an unchecked one says the action checks', async () => {
    backendDialog(backend({ capability: { verdict: 'unknown', reason: 'timeout' } }));
    expect(screen.getByText(/Needs atomic writes, which the proxy could not verify on hetzner-fsn1/)).toBeInTheDocument();
  });

  test('a legacy key in the slot blocks every change, with the server reason', async () => {
    backendDialog(backend({ encryption: { mode: 'aes256-gcm-proxy', has_key: true, key_id: 'k1', shim_active: true } }));
    for (const r of screen.getAllByRole('radio')) expect(r).toBeDisabled();
    expect(screen.getAllByText(/The legacy key slot still holds an older key/).length).toBeGreaterThan(0);
    expect(screen.getByRole('button', { name: 'Review' })).toBeDisabled();
  });

  test('the mode in use is not offered again, except KMS (another key id)', async () => {
    backendDialog(backend({ encryption: { mode: 'sse-kms', has_key: false, kms_key_id: 'alias/old', shim_active: false } }));
    expect(screen.getByRole('radio', { name: /AWS KMS/ })).toBeEnabled();
    expect(screen.getByRole('radio', { name: /S3-Managed/ })).toBeEnabled();
  });
});

describe('Backend: proxy encryption', () => {
  test('the key shows once; Review waits for the confirmation; the request replaces only this backend\'s block', async () => {
    http.on('POST', `${SECTION}/validate`, () => plan({ conversion_preview: [{ bucket: 'releases', objects: 1204, more: false, versioned: true }] }));
    http.on('PUT', SECTION, json({ ok: true, conversions: [{ bucket: 'releases', run: 'ab', job_id: 3 }] }));
    const user = userEvent.setup();
    backendDialog();
    await user.click(screen.getByRole('radio', { name: /Proxy Encryption/ }));
    expect(screen.getByText(/If you lose this key, the encrypted objects are unrecoverable/)).toBeInTheDocument();
    expect(screen.getByText(/DGP_BACKEND_HETZNER_FSN1_ENCRYPTION_KEY/)).toBeInTheDocument();
    expect(screen.getByRole('button', { name: 'Review' })).toBeDisabled();
    expect(screen.getByText('Confirm that you stored the key.')).toBeInTheDocument();
    await user.click(screen.getByRole('checkbox', { name: /I stored this key safely/ }));
    await user.click(screen.getByRole('button', { name: 'Review' }));
    // The review: the conversion count, the versioning note and the purge box.
    expect(await screen.findByText(/The 1,204 objects already in bucket releases are not encrypted yet/)).toBeInTheDocument();
    expect(screen.getByText(/The backend keeps old versions of bucket releases/)).toBeInTheDocument();
    const body = validates()[0].body as { backends: Array<Record<string, unknown>> };
    expect(body.backends).toHaveLength(2);
    expect(body.backends[0]).toMatchObject({ name: 'hetzner-fsn1', allow_local: true, encryption: { mode: 'aes256-gcm-proxy', key: expect.stringMatching(/^[0-9a-f]{64}$/) } });
    expect(body.backends[1]).toEqual({ name: 'aws-dr', type: 's3' });
    await user.click(screen.getByRole('checkbox', { name: /Also delete the old unencrypted versions/i }));
    await user.click(screen.getByRole('button', { name: 'Apply Encryption' }));
    await waitFor(() => expect(applied).toHaveBeenCalled());
    const put = puts()[0];
    expect(put.headers['if-match']).toBe('"v7"');
    expect(put.headers['x-dgp-purge-plaintext-versions']).toBe('true');
    expect(put.body).toEqual(validates()[0].body);
    expect(applied.mock.calls[0][0].started).toEqual([{ bucket: 'releases', run: 'ab', job_id: 3 }]);
  });

  test('without a versioned bucket there is no purge box and no purge header', async () => {
    http.on('POST', `${SECTION}/validate`, () => plan({ conversion_preview: [{ bucket: 'releases', objects: 1, more: false, versioned: false }] }));
    http.on('PUT', SECTION, json({ ok: true }));
    const user = userEvent.setup();
    backendDialog();
    await user.click(screen.getByRole('radio', { name: /Proxy Encryption/ }));
    await user.click(screen.getByRole('checkbox', { name: /I stored this key safely/ }));
    await user.click(screen.getByRole('button', { name: 'Review' }));
    expect(await screen.findByText(/The 1 object already in bucket releases is not encrypted yet/)).toBeInTheDocument();
    expect(screen.queryByRole('checkbox', { name: /old unencrypted versions/i })).toBeNull();
    await user.click(screen.getByRole('button', { name: 'Apply Encryption' }));
    await waitFor(() => expect(puts()).toHaveLength(1));
    expect(puts()[0].headers['x-dgp-purge-plaintext-versions']).toBeUndefined();
  });

  test('Generate Another Key replaces the key and clears the confirmation', async () => {
    const user = userEvent.setup();
    backendDialog();
    await user.click(screen.getByRole('radio', { name: /Proxy Encryption/ }));
    const shown = () => document.body.textContent!.match(/[0-9a-f]{64}/)?.[0];
    const first = shown();
    await user.click(screen.getByRole('checkbox', { name: /I stored this key safely/ }));
    await user.click(screen.getByRole('button', { name: 'Generate Another Key' }));
    expect(shown()).not.toBe(first);
    expect(screen.getByRole('checkbox', { name: /I stored this key safely/ })).not.toBeChecked();
  });

  test('a rotation names the retired key by id and keeps the legacy slot logic', async () => {
    http.on('POST', `${SECTION}/validate`, () => plan());
    http.on('PUT', SECTION, json({ ok: true }));
    http.on('GET', SECTION, () => sectionGet([{ name: 'hetzner-fsn1', type: 's3', encryption: { mode: 'aes256-gcm-proxy', key_id: 'k1' } }]));
    const user = userEvent.setup();
    backendDialog(backend({ encryption: { mode: 'aes256-gcm-proxy', has_key: true, key_id: 'k1', shim_active: false } }), 'rotate');
    expect(screen.getByRole('dialog', { name: 'Rotate the Key of hetzner-fsn1' })).toBeInTheDocument();
    await user.click(screen.getByRole('checkbox', { name: /I stored this key safely/ }));
    await user.click(screen.getByRole('button', { name: 'Review' }));
    await screen.findByText(wholeText(/The current key stays as a decrypt-only legacy key/));
    const sent = (validates()[0].body as { backends: Array<{ encryption: Record<string, unknown> }> }).backends[0].encryption;
    expect(sent).toMatchObject({ mode: 'aes256-gcm-proxy', key_id: null, legacy_key_id: 'k1' });
  });
});

describe('Backend: the other modes and the downgrade', () => {
  test('KMS needs its key id; the bucket-key option goes along', async () => {
    http.on('POST', `${SECTION}/validate`, () => plan());
    const user = userEvent.setup();
    backendDialog();
    await user.click(screen.getByRole('radio', { name: /AWS KMS/ }));
    expect(screen.getByRole('button', { name: 'Review' })).toBeDisabled();
    expect(screen.getByText('Enter the KMS key ARN or alias.')).toBeInTheDocument();
    await user.type(screen.getByRole('textbox', { name: /KMS Key ARN or Alias/ }), 'alias/prod');
    await user.click(screen.getByRole('checkbox', { name: /Enable S3 bucket keys/ }));
    await user.click(screen.getByRole('button', { name: 'Review' }));
    await screen.findByRole('button', { name: 'Apply Encryption' });
    expect((validates()[0].body as { backends: Array<{ encryption: object }> }).backends[0].encryption).toEqual({ mode: 'sse-kms', kms_key_id: 'alias/prod', bucket_key_enabled: false });
  });

  test('SSE-S3 needs no input', async () => {
    http.on('POST', `${SECTION}/validate`, () => plan());
    const user = userEvent.setup();
    backendDialog();
    await user.click(screen.getByRole('radio', { name: /S3-Managed/ }));
    expect(screen.getByRole('button', { name: 'Review' })).toBeEnabled();
  });

  test('turning encryption off warns, confirms the downgrade in the request, and the apply is destructive', async () => {
    http.on('POST', `${SECTION}/validate`, () => plan());
    http.on('PUT', SECTION, json({ ok: true }));
    const user = userEvent.setup();
    backendDialog(backend({ encryption: { mode: 'sse-s3', has_key: false, shim_active: false } }));
    await user.click(screen.getByRole('radio', { name: /No Encryption/ }));
    expect(screen.getByText(/will be stored as plaintext/)).toBeInTheDocument();
    await user.click(screen.getByRole('button', { name: 'Review' }));
    await screen.findByText(wholeText(/New writes to buckets that follow hetzner-fsn1 are stored as plaintext/));
    expect(validates()[0].headers['x-dgp-confirm-encryption-downgrade']).toBe('backend:hetzner-fsn1');
    await user.click(screen.getByRole('button', { name: 'Apply Encryption' }));
    await waitFor(() => expect(puts()).toHaveLength(1));
    expect(puts()[0].headers['x-dgp-confirm-encryption-downgrade']).toBe('backend:hetzner-fsn1');
  });
});

describe('Backend: refusals stay in the dialog', () => {
  test('a refused review shows the server reason and goes no further', async () => {
    http.on('POST', `${SECTION}/validate`, json({ ok: false, error: 'sse-kms is not available on a filesystem backend' }, 422));
    const user = userEvent.setup();
    backendDialog();
    await user.click(screen.getByRole('radio', { name: /S3-Managed/ }));
    await user.click(screen.getByRole('button', { name: 'Review' }));
    expect(await screen.findByRole('alert')).toHaveTextContent('sse-kms is not available on a filesystem backend');
    expect(screen.queryByRole('button', { name: 'Apply Encryption' })).toBeNull();
    expect(puts()).toHaveLength(0);
  });

  test('a review refused for a downgrade asks the confirm host; Cancel stays on the choice with no error and no second ask', async () => {
    const DOWN = { subject: 'releases', token: 'releases', kind: 'bucket', name: 'releases', before: 'sse-s3' };
    http.on('POST', `${SECTION}/validate`, json({ ok: false, error: 'refused', encryption_downgrades: [DOWN] }, 422));
    const user = userEvent.setup();
    http.on('GET', '/_/api/admin/backends', json({ default_backend: 'hetzner-fsn1', backends: [backend()] }));
    mount(<><BackendEncryptionDialog backend={backend()} intent="change" onClose={onClose} onApplied={applied} onSessionExpired={expired} /><NextStorageConfirmHost /></>);
    await user.click(screen.getByRole('radio', { name: /S3-Managed/ }));
    await user.click(screen.getByRole('button', { name: 'Review' }));
    const ask = await screen.findByRole('alertdialog', { name: 'Apply the Change?' });
    await user.click(within(ask).getByRole('button', { name: 'Cancel' }));
    await waitFor(() => expect(screen.queryByRole('alertdialog', { name: 'Apply the Change?' })).toBeNull());
    expect(screen.queryByRole('alert')).toBeNull();
    expect(screen.getByRole('button', { name: 'Review' })).toBeEnabled();
    expect(validates()).toHaveLength(1);
    expect(puts()).toHaveLength(0);
  });

  test('with no confirm host, a review refused for a downgrade names the downgrade in the dialog', async () => {
    const DOWN = { subject: 'releases', token: 'releases', kind: 'bucket', name: 'releases', before: 'sse-s3' };
    http.on('POST', `${SECTION}/validate`, json({ ok: false, error: 'refused', encryption_downgrades: [DOWN] }, 422));
    const user = userEvent.setup();
    backendDialog();
    await user.click(screen.getByRole('radio', { name: /S3-Managed/ }));
    await user.click(screen.getByRole('button', { name: 'Review' }));
    expect(await screen.findByRole('alert')).toHaveTextContent('New objects in bucket releases will be stored without encryption.');
    expect(puts()).toHaveLength(0);
  });

  test('a stale section (409) returns to the choice with the reason; Review checks the new version', async () => {
    http.on('POST', `${SECTION}/validate`, () => plan());
    http.on('PUT', SECTION, json({ error: 'stale' }, 409));
    const user = userEvent.setup();
    backendDialog();
    await user.click(screen.getByRole('radio', { name: /S3-Managed/ }));
    await user.click(screen.getByRole('button', { name: 'Review' }));
    await user.click(await screen.findByRole('button', { name: 'Apply Encryption' }));
    const alert = await screen.findByRole('alert');
    expect(alert).toHaveTextContent(/The storage settings changed in another tab or by another admin/);
    expect(alert).toHaveTextContent(/Nothing is applied/);
    expect(applied).not.toHaveBeenCalled();
    expect(screen.queryByRole('button', { name: 'Apply Encryption' })).toBeNull();
    await user.click(screen.getByRole('button', { name: 'Review' }));
    expect(await screen.findByRole('button', { name: 'Apply Encryption' })).toBeEnabled();
    expect(validates()).toHaveLength(2);
  });

  test('a refusal for missing atomic writes keeps its doc link', async () => {
    http.on('POST', `${SECTION}/validate`, () => plan());
    http.on('PUT', SECTION, json({ ok: false, error: 'hetzner-fsn1 has no atomic writes. See https://example.test/docs/backend-capability-validation', atomic_writes: { code: 'atomic_writes_required', backend: 'hetzner-fsn1', probe: 'non-cas', probe_result: 'x', doc_url: 'https://example.test' } }, 409));
    const user = userEvent.setup();
    backendDialog();
    await user.click(screen.getByRole('radio', { name: /S3-Managed/ }));
    await user.click(screen.getByRole('button', { name: 'Review' }));
    await user.click(await screen.findByRole('button', { name: 'Apply Encryption' }));
    const alert = await screen.findByRole('alert');
    expect(within(alert).getByRole('link', { name: /backend-capability-validation/ })).toBeInTheDocument();
    expect(applied).not.toHaveBeenCalled();
  });

  test('a saved-in-memory change that the file refused is reported with the answer', async () => {
    http.on('POST', `${SECTION}/validate`, () => plan());
    http.on('PUT', SECTION, json({ ok: true, persist_error: 'Read-only file system (os error 30)' }, 500));
    const user = userEvent.setup();
    backendDialog();
    await user.click(screen.getByRole('radio', { name: /S3-Managed/ }));
    await user.click(screen.getByRole('button', { name: 'Review' }));
    await user.click(await screen.findByRole('button', { name: 'Apply Encryption' }));
    await waitFor(() => expect(applied).toHaveBeenCalled());
    expect(applied.mock.calls[0][0].answer.persist_error).toMatch(/Read-only/);
  });

  test('an expired session goes to the sign-in', async () => {
    http.on('POST', `${SECTION}/validate`, json({ error: 'no session' }, 401));
    const user = userEvent.setup();
    backendDialog();
    await user.click(screen.getByRole('radio', { name: /S3-Managed/ }));
    await user.click(screen.getByRole('button', { name: 'Review' }));
    await waitFor(() => expect(expired).toHaveBeenCalled());
  });

  test('Back returns to the choice with the input kept', async () => {
    http.on('POST', `${SECTION}/validate`, () => plan());
    const user = userEvent.setup();
    backendDialog();
    await user.click(screen.getByRole('radio', { name: /AWS KMS/ }));
    await user.type(screen.getByRole('textbox', { name: /KMS Key ARN or Alias/ }), 'alias/x');
    await user.click(screen.getByRole('button', { name: 'Review' }));
    await user.click(await screen.findByRole('button', { name: 'Back' }));
    expect(screen.getByRole('textbox', { name: /KMS Key ARN or Alias/ })).toHaveValue('alias/x');
  });
});

describe('Bucket', () => {
  const bucketDialog = (e = eff({ source: 'bucket', mode: 'none', reencrypt: true, bucket_modes: ['none', 'aes256-gcm-proxy', 'sse-s3'] }), intent: 'change' | 'rotate' = 'change', capability: BackendInfo['capability'] = { verdict: 'cas-verified', via: 'probe' }) => {
    serveBucket(e);
    return mount(<BucketEncryptionDialog bucket="releases" eff={e} capability={capability} intent={intent} onClose={onClose} onApplied={applied} onSessionExpired={expired} />);
  };

  test('a bucket with its own key cannot inherit while objects use it', async () => {
    bucketDialog(bucketKeyEff());
    const inherit = screen.getByRole('radio', { name: /^Inherit/ });
    expect(inherit).toBeDisabled();
    expect(screen.getByText(/The bucket key must stay readable while objects use it/)).toBeInTheDocument();
  });

  test('without atomic writes the bucket key is off with the reason', async () => {
    bucketDialog(eff({ bucket_modes: ['none', 'aes256-gcm-proxy'] }), 'change', { verdict: 'non-cas' });
    expect(screen.getByRole('radio', { name: /Encrypt With a Bucket Key/ })).toBeDisabled();
    expect(screen.getByText(/Needs atomic writes, which hetzner-fsn1 does not support/)).toBeInTheDocument();
  });

  test('the key id is suggested, and a key id already in use is refused', async () => {
    const user = userEvent.setup();
    bucketDialog(eff({ bucket_modes: ['none', 'aes256-gcm-proxy'], legacy_key_id: 'releases-2026-01' }));
    await user.click(screen.getByRole('radio', { name: /Encrypt With a Bucket Key/ }));
    const id = screen.getByRole('textbox', { name: 'Key ID' });
    expect((id as HTMLInputElement).value).toMatch(/^releases-\d{4}-\d{2}$/);
    await user.clear(id);
    await user.type(id, 'releases-2026-01');
    expect(screen.getAllByText(/The bucket already uses key id releases-2026-01. A new key needs a new id/).length).toBeGreaterThan(0);
    await user.clear(id);
    await user.type(id, 'bad id!');
    expect(screen.getByRole('button', { name: 'Review' })).toBeDisabled();
  });

  test('a generated key needs its last 6 characters; changing the key id clears them', async () => {
    http.on('POST', `${SECTION}/validate`, () => plan());
    const user = userEvent.setup();
    bucketDialog(eff({ bucket_modes: ['none', 'aes256-gcm-proxy'] }));
    await user.click(screen.getByRole('radio', { name: /Encrypt With a Bucket Key/ }));
    const key = document.body.textContent!.match(/[0-9a-f]{64}/)![0];
    const tail = screen.getByRole('textbox', { name: /Last 6 Characters of the Key/ });
    expect(screen.getByRole('button', { name: 'Review' })).toBeDisabled();
    await user.type(tail, 'zzzzzz');
    expect((await screen.findAllByText('These are not the last 6 characters of the key.')).length).toBeGreaterThan(0);
    await user.clear(tail);
    await user.type(tail, key.slice(-6));
    expect(screen.getByRole('button', { name: 'Review' })).toBeEnabled();
    await user.type(screen.getByRole('textbox', { name: 'Key ID' }), 'x');
    expect(screen.getByRole('textbox', { name: /Last 6 Characters of the Key/ })).toHaveValue('');
    expect(screen.getByRole('button', { name: 'Review' })).toBeDisabled();
  });

  test('a pasted key must be 64 hex characters; no confirmation is asked', async () => {
    http.on('POST', `${SECTION}/validate`, () => plan());
    const user = userEvent.setup();
    bucketDialog(eff({ bucket_modes: ['none', 'aes256-gcm-proxy'] }));
    await user.click(screen.getByRole('radio', { name: /Encrypt With a Bucket Key/ }));
    await user.click(screen.getByRole('radio', { name: 'Paste a key' }));
    const field = screen.getByLabelText('Key');
    await user.type(field, 'abc');
    expect(screen.getAllByText('A key is exactly 64 hexadecimal characters (0-9, a-f)').length).toBeGreaterThan(0);
    await user.clear(field);
    await user.type(field, 'a'.repeat(64));
    expect(screen.getByRole('button', { name: 'Review' })).toBeEnabled();
  });

  test('a downloaded key file goes stale when the key id changes', async () => {
    const user = userEvent.setup();
    vi.stubGlobal('URL', Object.assign(URL, { createObjectURL: vi.fn(() => 'blob:x'), revokeObjectURL: vi.fn() }));
    bucketDialog(eff({ bucket_modes: ['none', 'aes256-gcm-proxy'] }));
    await user.click(screen.getByRole('radio', { name: /Encrypt With a Bucket Key/ }));
    await user.click(screen.getByRole('button', { name: 'Download Key File' }));
    await user.type(screen.getByRole('textbox', { name: 'Key ID' }), 'x');
    expect(screen.getByText(/The key file that you downloaded names another bucket or key id/)).toBeInTheDocument();
  });

  test('the bucket key request: one bucket, the backend pinned, the key and its id; the review names the conversion', async () => {
    http.on('POST', `${SECTION}/validate`, () => plan({ conversion_preview: [{ bucket: 'releases', objects: 3, more: false, versioned: false }] }));
    http.on('PUT', SECTION, json({ ok: true, conversions: [{ bucket: 'releases', run: 'ab', job_id: 2 }] }));
    const user = userEvent.setup();
    bucketDialog(eff({ pinned: false, bucket_modes: ['none', 'aes256-gcm-proxy'] }));
    await user.click(screen.getByRole('radio', { name: /Encrypt With a Bucket Key/ }));
    const key = document.body.textContent!.match(/[0-9a-f]{64}/)![0];
    await user.type(screen.getByRole('textbox', { name: /Last 6 Characters of the Key/ }), key.slice(-6));
    await user.click(screen.getByRole('button', { name: 'Review' }));
    expect(await screen.findByText(/The 3 objects already in bucket releases are not encrypted yet/)).toBeInTheDocument();
    await user.click(screen.getByRole('button', { name: 'Apply Encryption' }));
    await waitFor(() => expect(applied).toHaveBeenCalled());
    const sent = puts()[0].body as { buckets: { releases: { backend?: string; encryption: Record<string, string> } } };
    expect(sent.buckets.releases.backend).toBe('hetzner-fsn1');
    expect(sent.buckets.releases.encryption).toMatchObject({ mode: 'aes256-gcm-proxy', key, key_id: expect.stringMatching(/^releases-/) });
    expect(puts()[0].headers['if-match']).toBe('"v7"');
    // The pin keeps the bucket on its holder: the dialog confirms that row itself.
    expect(validates()[0].headers['x-dgp-confirm-storage-change']).toBe('bucket:releases');
    expect(puts()[0].headers['x-dgp-confirm-storage-change']).toBe('bucket:releases');
    expect(applied.mock.calls[0][0].converting).toBe(true);
  });

  test('a pin that makes an alias active sends no self-confirmation', async () => {
    http.on('POST', `${SECTION}/validate`, () => plan());
    const user = userEvent.setup();
    bucketDialog(eff({ pinned: false, pin_confirms_itself: false, bucket_modes: ['none', 'aes256-gcm-proxy'] }));
    await user.click(screen.getByRole('radio', { name: /Encrypt With a Bucket Key/ }));
    const key = document.body.textContent!.match(/[0-9a-f]{64}/)![0];
    await user.type(screen.getByRole('textbox', { name: /Last 6 Characters of the Key/ }), key.slice(-6));
    await user.click(screen.getByRole('button', { name: 'Review' }));
    await waitFor(() => expect(validates()).toHaveLength(1));
    expect((validates()[0].body as { buckets: { releases: { backend?: string } } }).buckets.releases.backend).toBe('hetzner-fsn1');
    // The row goes to the review: the user ticks it.
    expect(validates()[0].headers['x-dgp-confirm-storage-change']).toBeUndefined();
  });

  test('without a conversion the review says only new writes change', async () => {
    http.on('POST', `${SECTION}/validate`, () => plan());
    const user = userEvent.setup();
    bucketDialog(eff({ bucket_modes: ['none', 'aes256-gcm-proxy'] }));
    await user.click(screen.getByRole('radio', { name: /Encrypt With a Bucket Key/ }));
    const key = document.body.textContent!.match(/[0-9a-f]{64}/)![0];
    await user.type(screen.getByRole('textbox', { name: /Last 6 Characters of the Key/ }), key.slice(-6));
    await user.click(screen.getByRole('button', { name: 'Review' }));
    expect(await screen.findByText(/Only new writes change/)).toBeInTheDocument();
  });

  test('Off for an encrypting bucket warns, then carries the downgrade confirmation', async () => {
    http.on('POST', `${SECTION}/validate`, () => plan());
    http.on('PUT', SECTION, json({ ok: true }));
    const user = userEvent.setup();
    bucketDialog(bucketKeyEff());
    await user.click(screen.getByRole('radio', { name: /Off for This Bucket/ }));
    expect(screen.getByText(/New writes to this bucket will be stored as plaintext/)).toBeInTheDocument();
    await user.click(screen.getByRole('button', { name: 'Review' }));
    await screen.findByText(/New writes to releases are stored as plaintext/);
    expect(validates()[0].headers['x-dgp-confirm-encryption-downgrade']).toBe('releases');
    await user.click(screen.getByRole('button', { name: 'Apply Encryption' }));
    await waitFor(() => expect(puts()).toHaveLength(1));
    expect(puts()[0].headers['x-dgp-confirm-encryption-downgrade']).toBe('releases');
    expect((puts()[0].body as { buckets: { releases: { encryption: object } } }).buckets.releases.encryption).toEqual({ mode: 'none' });
  });

  test('SSE-KMS on a bucket needs its key id', async () => {
    http.on('POST', `${SECTION}/validate`, () => plan());
    const user = userEvent.setup();
    bucketDialog(eff({ bucket_modes: ['none', 'sse-kms'] }));
    await user.click(screen.getByRole('radio', { name: /SSE-KMS on This Bucket/ }));
    expect(screen.getByRole('button', { name: 'Review' })).toBeDisabled();
    await user.type(screen.getByRole('textbox', { name: /KMS Key ARN or Alias/ }), 'alias/b');
    await user.click(screen.getByRole('button', { name: 'Review' }));
    await screen.findByRole('button', { name: 'Apply Encryption' });
    expect((validates()[0].body as { buckets: { releases: { encryption: object } } }).buckets.releases.encryption).toEqual({ mode: 'sse-kms', kms_key_id: 'alias/b', bucket_key_enabled: true });
  });

  test('a rotation keeps the current key as the legacy key and asks for a new key id', async () => {
    http.on('POST', `${SECTION}/validate`, () => plan());
    const user = userEvent.setup();
    bucketDialog(bucketKeyEff(), 'rotate');
    expect(screen.getByRole('dialog', { name: 'Rotate the Key of releases' })).toBeInTheDocument();
    const key = document.body.textContent!.match(/[0-9a-f]{64}/)![0];
    const id = screen.getByRole('textbox', { name: 'Key ID' });
    await user.clear(id);
    await user.type(id, 'releases-next');
    await user.type(screen.getByRole('textbox', { name: /Last 6 Characters of the Key/ }), key.slice(-6));
    await user.click(screen.getByRole('button', { name: 'Review' }));
    expect(await screen.findByText(wholeText(/The current key stays as a decrypt-only legacy key/))).toBeInTheDocument();
  });

  test('an inherited proxy key is refused without atomic writes, as the bucket key is', async () => {
    bucketDialog(inheritedAesEff('hetzner-fsn1', 'k1', { source: 'bucket', mode: 'none', encrypts: false, bucket_modes: ['none', 'aes256-gcm-proxy'] }), 'change', { verdict: 'unknown', reason: 'timeout' });
    expect(screen.getByRole('radio', { name: /^Inherit/ })).toBeDisabled();
  });
});

describe('The review is the copy that is applied', () => {
  /** A validate that answers when the test says so. */
  const deferredValidate = () => {
    let release!: () => void;
    const gate = new Promise<void>((resolve) => {
      release = resolve;
    });
    http.on('POST', `${SECTION}/validate`, async () => {
      await gate;
      return plan();
    });
    return release;
  };
  const key = () => document.body.textContent!.match(/[0-9a-f]{64}/)?.[0];

  test('a key generated while the check runs is not applied, and the stored box does not matter', async () => {
    const release = deferredValidate();
    http.on('PUT', SECTION, json({ ok: true }));
    const user = userEvent.setup();
    backendDialog();
    await user.click(screen.getByRole('radio', { name: /Proxy Encryption/ }));
    const reviewed = key();
    await user.click(screen.getByRole('checkbox', { name: /I stored this key safely/ }));
    await user.click(screen.getByRole('button', { name: 'Review' }));
    // A press that gets through while the request runs changes nothing that is applied.
    await user.click(screen.getByRole('button', { name: 'Generate Another Key' }));
    release();
    await user.click(await screen.findByRole('button', { name: 'Apply Encryption' }));
    await waitFor(() => expect(puts()).toHaveLength(1));
    const sent = puts()[0].body as { backends: Array<{ name: string; encryption?: { key?: string } }> };
    expect(sent.backends.find((b) => b.name === 'hetzner-fsn1')?.encryption?.key).toBe(reviewed);
    expect(JSON.stringify(puts()[0].body)).not.toContain(key() ?? 'no key');
  });

  test('the form is read-only while the check runs, and the write waits for the review', async () => {
    const release = deferredValidate();
    const user = userEvent.setup();
    backendDialog();
    await user.click(screen.getByRole('radio', { name: /S3-Managed/ }));
    await user.click(screen.getByRole('button', { name: 'Review' }));
    expect(document.querySelector('.kit-adialog__fields')).toHaveAttribute('inert');
    expect(screen.getByRole('status')).toHaveTextContent('Checking the change…');
    release();
    await screen.findByRole('button', { name: 'Apply Encryption' });
    expect(puts()).toHaveLength(0);
  });

  test('the write sends the version and the body of the review, without a second read of the section', async () => {
    let reads = 0;
    http.on('GET', SECTION, () => {
      reads += 1;
      return new Response(JSON.stringify({ backends: [{ name: 'hetzner-fsn1', type: 's3' }] }), { status: 200, headers: { 'content-type': 'application/json', etag: `"v${reads}"` } });
    });
    http.on('POST', `${SECTION}/validate`, () => plan());
    http.on('PUT', SECTION, json({ ok: true }));
    const user = userEvent.setup();
    backendDialog();
    await user.click(screen.getByRole('radio', { name: /S3-Managed/ }));
    await user.click(screen.getByRole('button', { name: 'Review' }));
    await user.click(await screen.findByRole('button', { name: 'Apply Encryption' }));
    await waitFor(() => expect(puts()).toHaveLength(1));
    expect(reads).toBe(1);
    expect(puts()[0].headers['if-match']).toBe('"v1"');
    expect(puts()[0].body).toEqual(validates()[0].body);
  });

  test('a downgrade confirmation of the review travels with the write', async () => {
    http.on('POST', `${SECTION}/validate`, () => plan());
    http.on('PUT', SECTION, json({ ok: true }));
    const user = userEvent.setup();
    backendDialog(backend({ encryption: { mode: 'aes256-gcm-proxy', has_key: true, key_id: 'k1', shim_active: false } }));
    await user.click(screen.getByRole('radio', { name: /No Encryption/ }));
    await user.click(screen.getByRole('button', { name: 'Review' }));
    await user.click(await screen.findByRole('button', { name: 'Apply Encryption' }));
    await waitFor(() => expect(puts()).toHaveLength(1));
    expect(validates()[0].headers['x-dgp-confirm-encryption-downgrade']).toBe('backend:hetzner-fsn1');
    expect(puts()[0].headers['x-dgp-confirm-encryption-downgrade']).toBe('backend:hetzner-fsn1');
  });

  test('a bucket review keeps the setting it started from when the bucket changes under it', async () => {
    http.on('POST', `${SECTION}/validate`, () => plan());
    const user = userEvent.setup();
    const before = eff({ bucket_modes: ['none', 'aes256-gcm-proxy', 'sse-s3'] });
    const dialog = (e: ReturnType<typeof eff>) => (
      <RouterProvider navigate={vi.fn()}><ToastProvider><BucketEncryptionDialog bucket="releases" eff={e} capability={{ verdict: 'cas-verified', via: 'probe' }} intent="change" onClose={onClose} onApplied={applied} onSessionExpired={expired} /></ToastProvider></RouterProvider>
    );
    serveBucket(before);
    const { rerender } = renderWithQuery(dialog(before));
    await user.click(screen.getByRole('radio', { name: /Off for This Bucket/ }));
    await user.click(screen.getByRole('button', { name: 'Review' }));
    await screen.findByRole('button', { name: 'Apply Encryption' });
    const from = () => screen.getByText('From').closest('[class~="kit-row"]')!;
    expect(from()).toHaveTextContent(describeBucketEncryption(before).label);
    rerender(dialog(eff({ source: 'bucket', mode: 'aes256-gcm-proxy', has_key: true, key_id: 'k9', encrypts: true })));
    expect(from()).toHaveTextContent(describeBucketEncryption(before).label);
  });
});

describe('A route change between open and review', () => {
  const caps = { verdict: 'cas-verified', via: 'probe' } as const;

  test('a bucket review builds its body from the read: the pin follows the bucket, not the open dialog', async () => {
    http.on('POST', `${SECTION}/validate`, () => plan());
    http.on('PUT', SECTION, json({ ok: true }));
    const user = userEvent.setup();
    const opened = eff({ pinned: false, backend: 'hetzner-fsn1', bucket_modes: ['none', 'sse-kms'] });
    serveBucket(eff({ pinned: false, backend: 'aws-dr', bucket_modes: ['none', 'sse-kms'] }));
    mount(<BucketEncryptionDialog bucket="releases" eff={opened} capability={caps} intent="change" onClose={onClose} onApplied={applied} onSessionExpired={expired} />);
    await user.click(screen.getByRole('radio', { name: /SSE-KMS on This Bucket/ }));
    await user.type(screen.getByRole('textbox', { name: /KMS Key ARN or Alias/ }), 'alias/b');
    await user.click(screen.getByRole('button', { name: 'Review' }));
    await user.click(await screen.findByRole('button', { name: 'Apply Encryption' }));
    await waitFor(() => expect(puts()).toHaveLength(1));
    const sent = (b: unknown) => (b as { buckets: { releases: { backend?: string } } }).buckets.releases.backend;
    expect(sent(validates()[0].body)).toBe('aws-dr');
    expect(sent(puts()[0].body)).toBe('aws-dr');
  });

  test('a bucket that another admin already turned off needs no downgrade confirmation', async () => {
    http.on('POST', `${SECTION}/validate`, () => plan());
    const user = userEvent.setup();
    serveBucket(eff({ bucket_modes: ['none', 'aes256-gcm-proxy'] }));
    mount(<BucketEncryptionDialog bucket="releases" eff={bucketKeyEff()} capability={caps} intent="change" onClose={onClose} onApplied={applied} onSessionExpired={expired} />);
    await user.click(screen.getByRole('radio', { name: /Off for This Bucket/ }));
    await user.click(screen.getByRole('button', { name: 'Review' }));
    await screen.findByRole('button', { name: 'Apply Encryption' });
    expect(validates()[0].headers['x-dgp-confirm-encryption-downgrade']).toBeUndefined();
  });

  test('a backend that another admin already turned off needs no downgrade confirmation', async () => {
    http.on('POST', `${SECTION}/validate`, () => plan());
    const user = userEvent.setup();
    const opened = backend({ encryption: { mode: 'sse-s3', has_key: false, shim_active: false } });
    http.on('GET', '/_/api/admin/backends', json({ default_backend: 'hetzner-fsn1', backends: [backend()] }));
    mount(<BackendEncryptionDialog backend={opened} intent="change" onClose={onClose} onApplied={applied} onSessionExpired={expired} />);
    await user.click(screen.getByRole('radio', { name: /No Encryption/ }));
    await user.click(screen.getByRole('button', { name: 'Review' }));
    await screen.findByRole('button', { name: 'Apply Encryption' });
    expect(validates()[0].headers['x-dgp-confirm-encryption-downgrade']).toBeUndefined();
  });
});

describe('The warning about a lost key', () => {
  test('the backend and the bucket dialog show it in the same form: a callout', async () => {
    const user = userEvent.setup();
    const { unmount } = backendDialog();
    await user.click(screen.getByRole('radio', { name: /Proxy Encryption/ }));
    expect(screen.getByText(/If you lose this key, the encrypted objects are unrecoverable/).closest('.next-callout')).not.toBeNull();
    unmount();
    serveBucket(eff());
    mount(<BucketEncryptionDialog bucket="releases" eff={eff()} capability={{ verdict: 'cas-verified', via: 'probe' }} intent="change" onClose={onClose} onApplied={applied} onSessionExpired={expired} />);
    await user.click(screen.getByRole('radio', { name: /Encrypt With a Bucket Key/ }));
    expect(screen.getByText(/If you lose this key, the encrypted objects are unrecoverable/).closest('.next-callout')).not.toBeNull();
  });
});
