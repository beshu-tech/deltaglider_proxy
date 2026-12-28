/**
 * Issue #116 P2: the Encryption group of the bucket card. It shows the
 * server's `effective_encryption`, offers the modes that the server accepts
 * on a bucket, and applies one bucket merge-patch with the confirmation
 * headers that the server needs.
 */
import { screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import BucketEncryptionGroup from '../components/BucketEncryptionGroup';
import { StorageConfirmHost } from '../components/StorageConfirmHost';
import type { EffectiveEncryption } from '../adminApi';
import { json, mockFetch, versioned } from '../test/fetchMock';
import { renderWithQuery } from '../test/render';
import { bucketKeyEff, eff } from '../test/encryption';
import { registerStorageAsker } from '../confirmBroker';

const SECTION = '/_/api/admin/config/section/storage';
const VALIDATE = '/_/api/admin/config/section/storage/validate';
const USAGE = '/_/api/admin/backends/hetzner-fsn1/legacy-key-usage';
const ORIGINS = '/_/api/admin/buckets';

let http: ReturnType<typeof mockFetch>;
/** What the server holds now: the review reads it and builds the body from it. */
let served: EffectiveEncryption;
beforeEach(() => {
  http = mockFetch();
  http.on('GET', ORIGINS, () => json({ buckets: [{ name: 'db-archive', effective_encryption: served }] }));
  http.on('GET', SECTION, versioned({ buckets: {} }));
  http.on('POST', VALIDATE, json({ ok: true, warnings: [], diff: { storage: { 'buckets.db-archive.encryption.mode': { before: 'x', after: 'y' } } } }));
  http.on('PUT', SECTION, json({ ok: true, warnings: [] }));
});
afterEach(() => vi.unstubAllGlobals());

function renderGroup(e: EffectiveEncryption, onApplied = vi.fn(), blockedReason: string | null = null) {
  served = e;
  renderWithQuery(<BucketEncryptionGroup bucket="db-archive" eff={e} onApplied={onApplied} blockedReason={blockedReason} />);
  return onApplied;
}

test('the radio names the backend mode and offers the modes the server accepts', () => {
  renderGroup(eff());
  const group = screen.getByRole('radiogroup', { name: 'Encryption of this bucket' });
  expect(within(group).getByText('Inherit — hetzner-fsn1: plaintext')).toBeInTheDocument();
  expect(within(group).getByText('Encrypt with a bucket key')).toBeInTheDocument();
  expect(within(group).getByText('Off for this bucket')).toBeInTheDocument();
  expect(within(group).queryByText('SSE-KMS on this bucket')).toBeNull();
  expect(screen.getByText('Now: Not encrypted.')).toBeInTheDocument();
});

test('a native mode appears when the server accepts it on a bucket', () => {
  renderGroup(eff({ bucket_modes: ['none', 'aes256-gcm-proxy', 'sse-kms'] }));
  expect(screen.getByText('SSE-KMS on this bucket')).toBeInTheDocument();
});

test('enabling a bucket key: the last 6 characters gate the apply; the body pins the backend', async () => {
  const user = userEvent.setup();
  const onApplied = renderGroup(eff({ pinned: false }));
  await user.click(screen.getByText('Encrypt with a bucket key'));
  const review = screen.getByRole('button', { name: 'Review & apply' });
  expect(review).toBeDisabled();
  const key = (screen.getByLabelText('Generated key') as HTMLTextAreaElement).value;
  expect(key).toMatch(/^[0-9a-f]{64}$/);
  expect((screen.getByLabelText('Key id') as HTMLInputElement).value).toMatch(/^db-archive-\d{4}-\d{2}$/);
  expect(screen.getByRole('button', { name: /Download key file/ })).toBeInTheDocument();
  expect(screen.getByTestId('bucket-key-yaml')).toHaveTextContent('key: ${env:DB_ARCHIVE_ENCRYPTION_KEY}');
  await user.type(screen.getByLabelText('Last 6 characters of the key'), '000000');
  expect(review).toBeDisabled();
  await user.clear(screen.getByLabelText('Last 6 characters of the key'));
  await user.type(screen.getByLabelText('Last 6 characters of the key'), key.slice(-6));
  await waitFor(() => expect(review).toBeEnabled());
  await user.click(review);

  const dialog = await screen.findByRole('dialog');
  expect(dialog).toHaveTextContent(/Only new writes change/);
  // Encryption runs only on backends with atomic writes (N2): no write gate, no 503.
  expect(dialog).not.toHaveTextContent(/temporary 503/);
  const [validate] = http.callsTo('POST', VALIDATE);
  const body = validate.body as { buckets: Record<string, { backend?: string; encryption: Record<string, string> }> };
  expect(body.buckets['db-archive'].backend).toBe('hetzner-fsn1');
  expect(body.buckets['db-archive'].encryption).toMatchObject({ mode: 'aes256-gcm-proxy', key, key_id: expect.stringMatching(/^db-archive-/) });
  expect(validate.headers['x-dgp-confirm-encryption-downgrade']).toBeUndefined();
  // The pin keeps the bucket on its holder: the surface confirms that row itself.
  expect(validate.headers['x-dgp-confirm-storage-change']).toBe('bucket:db-archive');

  await user.click(within(dialog).getByRole('button', { name: /Apply/ }));
  await waitFor(() => expect(http.callsTo('PUT', SECTION)).toHaveLength(1));
  expect(http.callsTo('PUT', SECTION)[0].body).toEqual(validate.body);
  expect(http.callsTo('PUT', SECTION)[0].headers['x-dgp-confirm-storage-change']).toBe('bucket:db-archive');
  await waitFor(() => expect(onApplied).toHaveBeenCalledTimes(1));
});

test('a closed confirm host opens no review and writes nothing', async () => {
  const DOWN = { subject: 'backend:hetzner-fsn1', token: 'backend:hetzner-fsn1', kind: 'backend', name: 'hetzner-fsn1', before: 'aes' };
  http.on('POST', VALIDATE, json({ ok: false, error: 'refused', encryption_downgrades: [DOWN] }, 422));
  const ask = vi.fn(async () => null);
  const undo = registerStorageAsker(ask);
  try {
    const user = userEvent.setup();
    renderGroup(eff({ pinned: false }));
    await user.click(screen.getByText('Encrypt with a bucket key'));
    const key = (screen.getByLabelText('Generated key') as HTMLTextAreaElement).value;
    await user.type(screen.getByLabelText('Last 6 characters of the key'), key.slice(-6));
    const review = screen.getByRole('button', { name: 'Review & apply' });
    await waitFor(() => expect(review).toBeEnabled());
    await user.click(review);
    await waitFor(() => expect(ask).toHaveBeenCalledTimes(1));
    await waitFor(() => expect(review).toBeEnabled());
    expect(screen.queryByRole('dialog')).toBeNull();
    expect(http.callsTo('PUT', SECTION)).toHaveLength(0);
  } finally {
    undo();
  }
});

test('a pin that makes an alias active sends no self-confirmation', async () => {
  const user = userEvent.setup();
  renderGroup(eff({ pinned: false, pin_confirms_itself: false }));
  await user.click(screen.getByText('Encrypt with a bucket key'));
  const key = (screen.getByLabelText('Generated key') as HTMLTextAreaElement).value;
  await user.type(screen.getByLabelText('Last 6 characters of the key'), key.slice(-6));
  const review = screen.getByRole('button', { name: 'Review & apply' });
  await waitFor(() => expect(review).toBeEnabled());
  await user.click(review);
  await waitFor(() => expect(http.callsTo('POST', VALIDATE)).toHaveLength(1));
  const [validate] = http.callsTo('POST', VALIDATE);
  expect((validate.body as { buckets: Record<string, { backend?: string }> }).buckets['db-archive'].backend).toBe('hetzner-fsn1');
  // The row goes to the review: the user ticks it.
  expect(validate.headers['x-dgp-confirm-storage-change']).toBeUndefined();
});

test('a refused dry run of an alias pin asks the host; the ticks resend the dry run and the PUT with all@', async () => {
  const ALL = 'all@d9';
  const row = { class: 'bucket', subject: "bucket 'db-archive'", token: 'bucket:db-archive', covers: ["bucket 'db-archive'", "the unrouted bucket 'logs' on 'hetzner-fsn1'"], before: 'unrouted', after: "bucket 'logs' on backend 'hetzner-fsn1'", confirmed: false };
  http.on('POST', VALIDATE, (req) => () =>
    req.headers['x-dgp-confirm-storage-change'] === ALL
      ? json({ ok: true, warnings: [], diff: { storage: { 'buckets.db-archive.backend': { before: null, after: 'hetzner-fsn1' } } } })
      : json({ ok: false, warnings: [], error: 'config refused', storage_changes: [row], storage_confirm_all: ALL }, 422));
  const user = userEvent.setup();
  served = eff({ pinned: false, pin_confirms_itself: false });
  renderWithQuery(<><BucketEncryptionGroup bucket="db-archive" eff={served} onApplied={vi.fn()} blockedReason={null} /><StorageConfirmHost /></>);
  await user.click(screen.getByText('Encrypt with a bucket key'));
  const key = (screen.getByLabelText('Generated key') as HTMLTextAreaElement).value;
  await user.type(screen.getByLabelText('Last 6 characters of the key'), key.slice(-6));
  const review = screen.getByRole('button', { name: 'Review & apply' });
  await waitFor(() => expect(review).toBeEnabled());
  await user.click(review);
  const ask = await screen.findByRole('dialog', { name: 'Stored Objects Not Served' });
  await user.click(within(ask).getByRole('checkbox', { name: /now maps to bucket 'logs'/ }));
  await user.click(within(ask).getByRole('button', { name: 'Apply' }));
  await waitFor(() => expect(http.callsTo('POST', VALIDATE)).toHaveLength(2));
  expect(http.callsTo('POST', VALIDATE).map((c) => c.headers['x-dgp-confirm-storage-change'])).toEqual([undefined, ALL]);
  const apply = await screen.findByText('Review changes before applying');
  await user.click(within(apply.closest('.ant-modal') as HTMLElement).getByRole('button', { name: /Apply/ }));
  await waitFor(() => expect(http.callsTo('PUT', SECTION)).toHaveLength(1));
  expect(http.callsTo('PUT', SECTION)[0].headers['x-dgp-confirm-storage-change']).toBe(ALL);
});

test('off on an encrypted bucket is confirmed and carries the downgrade header', async () => {
  const user = userEvent.setup();
  renderGroup(bucketKeyEff({ previous_locations: ['old-aaa'], opaque_etag: true }));
  await user.click(screen.getByText('Off for this bucket'));
  expect(screen.getByText('New writes to this bucket will be plaintext')).toBeInTheDocument();
  await user.click(screen.getByRole('button', { name: 'Review & apply' }));
  const confirm = await screen.findByRole('dialog');
  expect(confirm).toHaveTextContent(/Store new writes to db-archive as plaintext/);
  expect(confirm).toHaveTextContent(/decrypt-only legacy key/);
  await user.click(within(confirm).getByRole('button', { name: 'Store as plaintext' }));
  await waitFor(() => expect(http.callsTo('POST', VALIDATE)).toHaveLength(1));
  const [validate] = http.callsTo('POST', VALIDATE);
  expect(validate.headers['x-dgp-confirm-encryption-downgrade']).toBe('db-archive');
  // A pinned bucket sends no pin, so no storage confirmation.
  expect(validate.headers['x-dgp-confirm-storage-change']).toBeUndefined();
  expect(validate.body).toEqual({
    buckets: { 'db-archive': { encryption: { mode: 'none', previous_locations: null, opaque_etag: null } } },
  });
  const apply = await screen.findByText('Review changes before applying');
  await user.click(within(apply.closest('.ant-modal') as HTMLElement).getByRole('button', { name: /Apply/ }));
  await waitFor(() => expect(http.callsTo('PUT', SECTION)).toHaveLength(1));
  expect(http.callsTo('PUT', SECTION)[0].headers['x-dgp-confirm-encryption-downgrade']).toBe('db-archive');
});

test('off on a keyless proxy bucket also confirms the downgrade', async () => {
  const user = userEvent.setup();
  renderGroup(bucketKeyEff({ has_key: false, encrypts: false }));
  await user.click(screen.getByText('Off for this bucket'));
  await user.click(screen.getByRole('button', { name: 'Review & apply' }));
  await user.click(within(await screen.findByRole('dialog')).getByRole('button', { name: 'Store as plaintext' }));
  await waitFor(() => expect(http.callsTo('POST', VALIDATE)).toHaveLength(1));
  expect(http.callsTo('POST', VALIDATE)[0].headers['x-dgp-confirm-encryption-downgrade']).toBe('db-archive');
});

test('a declined downgrade sends nothing', async () => {
  const user = userEvent.setup();
  renderGroup(bucketKeyEff());
  await user.click(screen.getByText('Off for this bucket'));
  await user.click(screen.getByRole('button', { name: 'Review & apply' }));
  const confirm = await screen.findByRole('dialog');
  await user.click(within(confirm).getByRole('button', { name: 'Cancel' }));
  expect(http.callsTo('POST', VALIDATE)).toHaveLength(0);
});

test('inherit is blocked while the bucket holds its own key, with the way out', () => {
  renderGroup(bucketKeyEff());
  const inherit = screen.getByRole('radio', { name: /Inherit/ });
  expect(inherit).toBeDisabled();
  expect(screen.getByText(/Choose "Off for this bucket" first/)).toBeInTheDocument();
});

test('rotate needs a free legacy slot', async () => {
  const user = userEvent.setup();
  renderGroup(bucketKeyEff({ legacy_key_id: 'db-archive-2026-04' }));
  expect(screen.getByRole('button', { name: /Rotate key/ })).toBeDisabled();
  vi.unstubAllGlobals();
  http = mockFetch();
  renderGroup(bucketKeyEff());
  const rotate = screen.getAllByRole('button', { name: /Rotate key/ }).find((b) => !(b as HTMLButtonElement).disabled)!;
  await user.click(rotate);
  // The current key id cannot be reused for the new key.
  await user.clear(screen.getByLabelText('Key id'));
  await user.type(screen.getByLabelText('Key id'), 'db-archive-2026-10');
  expect(screen.getByText(/already uses key id db-archive-2026-10/)).toBeInTheDocument();
});

test('an env-sourced key is read-only with a from env badge', () => {
  renderGroup(bucketKeyEff({ key_env: 'DB_ARCHIVE_KEY' }));
  expect(screen.getByText('from env DB_ARCHIVE_KEY')).toBeInTheDocument();
  for (const r of screen.getAllByRole('radio')) expect(r).toBeDisabled();
  expect(screen.queryByRole('button', { name: /Rotate key/ })).toBeNull();
});

test('unsaved staged edits block an immediate encryption change', () => {
  renderGroup(eff(), vi.fn(), 'Apply or discard the unsaved bucket changes first.');
  expect(screen.getByText('Apply or discard the unsaved bucket changes first.')).toBeInTheDocument();
  for (const r of screen.getAllByRole('radio')) expect(r).toBeDisabled();
});

test('clear legacy key: a per-bucket scan, then the removal header', async () => {
  const user = userEvent.setup();
  http.on(
    'GET',
    USAGE,
    json({
      backend: 'hetzner-fsn1',
      bucket: 'db-archive',
      legacy_key_id: 'db-archive-2026-04',
      buckets: ['db-archive', 'downloads'],
      objects_scanned: 10,
      objects_under_legacy_key: 0,
      references_scanned: 1,
      references_under_legacy_key: 0,
      examples: [],
      errors: [],
      complete: true,
      limit: 50000,
      safe_to_clear: true,
    }),
  );
  const onApplied = renderGroup(eff({ source: 'bucket', legacy_key_id: 'db-archive-2026-04', reencrypt: true }));
  const clear = screen.getByRole('button', { name: 'Clear legacy key' });
  expect(clear).toBeDisabled();
  await user.click(screen.getByRole('button', { name: 'Check usage' }));
  await waitFor(() => expect(clear).toBeEnabled());
  expect(http.calls.find((c) => c.path.startsWith(USAGE))?.path).toContain('bucket=db-archive');
  await user.click(clear);
  const dialog = await screen.findByRole('dialog');
  expect(dialog).toHaveTextContent(/from bucket db-archive/);
  await user.click(within(dialog).getByRole('button', { name: 'Clear' }));
  await waitFor(() => expect(http.callsTo('PUT', SECTION)).toHaveLength(1));
  const put = http.callsTo('PUT', SECTION)[0];
  expect(put.headers['x-dgp-confirm-key-removal']).toBe('db-archive-2026-04');
  expect(put.body).toEqual({ buckets: { 'db-archive': { encryption: { legacy_key: null, legacy_key_id: null } } } });
  await waitFor(() => expect(onApplied).toHaveBeenCalled());
});

test('a refusal of the server shows in the group', async () => {
  const user = userEvent.setup();
  http.on('POST', VALIDATE, json({ ok: false, error: 'config refused: bucket encryption needs a witness' }));
  renderGroup(bucketKeyEff());
  await user.click(screen.getByText('Off for this bucket'));
  await user.click(screen.getByRole('button', { name: 'Review & apply' }));
  await user.click(within(await screen.findByRole('dialog')).getByRole('button', { name: 'Store as plaintext' }));
  // The apply dialog shows the server's error and offers no apply.
  expect(await screen.findByText(/needs a witness/)).toBeInTheDocument();
});

/** Review P2, defect 3: the confirmation covers the key id too. */
test('a key id edited after the confirmation clears it, and a stale key file must be downloaded again', async () => {
  // No timer after the keys: the parent must hold the new state when the keystroke returns.
  const user = userEvent.setup({ delay: null });
  const create = vi.spyOn(URL, 'createObjectURL').mockReturnValue('blob:x');
  vi.spyOn(URL, 'revokeObjectURL').mockImplementation(() => {});
  renderGroup(eff());
  await user.click(screen.getByText('Encrypt with a bucket key'));
  const key = (screen.getByLabelText('Generated key') as HTMLTextAreaElement).value;
  await user.click(screen.getByRole('button', { name: /Download key file/ }));
  expect(create).toHaveBeenCalled();
  await user.type(screen.getByLabelText('Last 6 characters of the key'), key.slice(-6));
  const review = screen.getByRole('button', { name: 'Review & apply' });
  await waitFor(() => expect(review).toBeEnabled());
  await user.type(screen.getByLabelText('Key id'), 'x');
  expect(screen.getByLabelText('Last 6 characters of the key')).toHaveValue('');
  expect(review).toBeDisabled();
  expect(screen.getByText(/names another bucket or key id/)).toBeInTheDocument();
  await user.type(screen.getByLabelText('Last 6 characters of the key'), key.slice(-6));
  expect(review).toBeDisabled();
  await user.click(screen.getByRole('button', { name: /Download key file/ }));
  await waitFor(() => expect(review).toBeEnabled());
});

test('apply sends the reviewed version and body without re-fetching, and returns to review on 409', async () => {
  let reads = 0;
  http.on('GET', SECTION, () => {
    reads += 1;
    return new Response(JSON.stringify({ buckets: {} }), {
      status: 200,
      headers: { 'content-type': 'application/json', etag: `"v${reads}"` },
    });
  });
  http.on('PUT', SECTION, json({ ok: false, error: 'config_conflict: storage changed', current_version: 'v2' }, 409));

  const user = userEvent.setup();
  const onApplied = vi.fn();
  const initial = eff({ pinned: false, backend: 'hetzner-fsn1', bucket_modes: ['none', 'aes256-gcm-proxy', 'sse-s3'] });
  served = initial;
  const { rerender } = renderWithQuery(
    <BucketEncryptionGroup bucket="db-archive" eff={initial} onApplied={onApplied} />,
  );

  await user.click(screen.getByText('SSE-S3 on this bucket'));
  await user.click(screen.getByRole('button', { name: 'Review & apply' }));
  const dialog = await screen.findByRole('dialog');
  expect(reads).toBe(1);
  const reviewedBody = http.callsTo('POST', VALIDATE)[0].body;
  expect(reviewedBody).toEqual({ buckets: { 'db-archive': { backend: 'hetzner-fsn1', encryption: { mode: 'sse-s3' } } } });

  // Concurrent change before Apply: the prop updates to a different backend.
  rerender(
    <BucketEncryptionGroup
      bucket="db-archive"
      eff={eff({ pinned: false, backend: 'aws-dr', bucket_modes: ['none', 'aes256-gcm-proxy', 'sse-s3'] })}
      onApplied={onApplied}
    />,
  );

  await user.click(within(dialog).getByRole('button', { name: /Apply/ }));
  await waitFor(() => expect(http.callsTo('PUT', SECTION)).toHaveLength(1));
  expect(reads).toBe(1);
  const put = http.callsTo('PUT', SECTION)[0];
  expect(put.headers['if-match']).toBe('"v1"');
  expect(put.body).toEqual(reviewedBody);
  expect(onApplied).not.toHaveBeenCalled();

  await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
  expect(
    await screen.findByText(/The storage settings changed in another tab or by another admin\. Nothing is applied\. Review the change again\./),
  ).toBeInTheDocument();
});

test('the review builds its body from the read of this moment, not from the page', async () => {
  const user = userEvent.setup();
  renderGroup(eff({ pinned: false, backend: 'hetzner-fsn1', bucket_modes: ['none', 'aes256-gcm-proxy', 'sse-s3'] }));
  // Another admin moved the bucket after the page loaded.
  served = eff({ pinned: false, backend: 'aws-dr', bucket_modes: ['none', 'aes256-gcm-proxy', 'sse-s3'] });
  await user.click(screen.getByText('SSE-S3 on this bucket'));
  await user.click(screen.getByRole('button', { name: 'Review & apply' }));
  await screen.findByRole('dialog');
  const body = http.callsTo('POST', VALIDATE)[0].body as { buckets: Record<string, { backend?: string }> };
  expect(body.buckets['db-archive'].backend).toBe('aws-dr');
});

test('previous bucket names: the editor shows the list, checks its shape and applies one patch', async () => {
  const user = userEvent.setup();
  const onApplied = renderGroup({ ...bucketKeyEff(), previous_locations: ['releases-2025'] });
  expect(screen.getByTestId('previous-locations-now')).toHaveTextContent('releases-2025');
  await user.click(screen.getByRole('button', { name: 'Previous bucket names' }));
  const editor = screen.getByTestId('previous-locations-editor');
  const input = within(editor).getByLabelText('Old bucket name');
  expect((input as HTMLInputElement).value).toBe('releases-2025');
  const review = screen.getByRole('button', { name: 'Review & apply' });
  await user.clear(input);
  await user.type(input, 'releases/v1');
  expect(editor).toHaveTextContent(/not a bucket name/);
  expect(review).toBeDisabled();
  await user.clear(input);
  await user.type(input, 'releases-2024');
  await waitFor(() => expect(review).toBeEnabled());
  await user.click(review);
  const dialog = await screen.findByRole('dialog');
  expect(dialog).toHaveTextContent(/re-encrypt job/);
  const [validate] = http.callsTo('POST', VALIDATE);
  const body = validate.body as { buckets: Record<string, { encryption: Record<string, unknown> }> };
  expect(body.buckets['db-archive'].encryption).toEqual({ previous_locations: ['releases-2024'] });
  expect(validate.headers['x-dgp-confirm-encryption-downgrade']).toBeUndefined();
  await user.click(within(dialog).getByRole('button', { name: /Apply/ }));
  await waitFor(() => expect(onApplied).toHaveBeenCalledTimes(1));
});

test('opaque ETag switch shows on S3 proxy-AES buckets and sends one merge-patch', async () => {
  const user = userEvent.setup();
  const onApplied = renderGroup({
    ...bucketKeyEff(),
    bucket_modes: ['none', 'aes256-gcm-proxy', 'sse-s3', 'sse-kms'],
    opaque_etag: false,
  });
  const toggle = screen.getByTestId('bucket-opaque-etag-switch');
  await user.click(toggle);
  const dialog = await screen.findByRole('dialog');
  const [validate] = http.callsTo('POST', VALIDATE);
  const body = validate.body as { buckets: Record<string, { encryption: Record<string, unknown> }> };
  expect(body.buckets['db-archive'].encryption).toEqual({ opaque_etag: true });
  await user.click(within(dialog).getByRole('button', { name: /Apply/ }));
  await waitFor(() => expect(onApplied).toHaveBeenCalledTimes(1));
});
