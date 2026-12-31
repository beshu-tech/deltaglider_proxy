/**
 * #120, conversion marker (docs/plan/encryption-conversion-marker.md P6):
 * turning on proxy AES over objects names how many the job encrypts and
 * that they stay readable; the bucket and backend cards show one row per
 * open conversion (running %, Resume, deadline passed, objects stored
 * after the cutoff).
 */
import { formatDateTime } from '../dateTime';
import { screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import BackendEncryptionEditor from '../components/BackendEncryptionEditor';
import BackendsPanel from '../components/BackendsPanel';
import BucketEncryptionGroup from '../components/BucketEncryptionGroup';
import PurgeVersionsBox from '../components/PurgeVersionsBox';
import { StorageConfirmHost } from '../components/StorageConfirmHost';
import type { ConversionView, EffectiveEncryption } from '../adminApi';
import { NavigationContext } from '../NavigationContext';
import { json, mockFetch, versioned } from '../test/fetchMock';
import { renderWithQuery } from '../test/render';
import { bucketKeyEff, eff } from '../test/encryption';

const SECTION = '/_/api/admin/config/section/storage';
const VALIDATE = '/_/api/admin/config/section/storage/validate';
const REENCRYPT = '/_/api/admin/jobs';
const RUN = 'a'.repeat(32);

function view(over: Partial<ConversionView> = {}): ConversionView {
  return {
    open: true,
    cutoff: 1_793_000_000,
    deadline: 1_793_604_800,
    run: RUN,
    adopted_after_cutoff: 0,
    job_on_this_node: null,
    ...over,
  };
}

let http: ReturnType<typeof mockFetch>;
beforeEach(() => {
  http = mockFetch();
  http.on('GET', SECTION, versioned({ buckets: {} }));
  http.on('PUT', SECTION, json({ ok: true, warnings: [] }));
  http.on('POST', REENCRYPT, json({ started: [{ bucket: 'db-archive', job_id: 9 }], errors: [] }));
});
afterEach(() => vi.unstubAllGlobals());

function renderGroup(e: EffectiveEncryption, navigate = vi.fn()) {
  // The review builds its body from a read of this moment.
  http.on('GET', '/_/api/admin/buckets', json({ buckets: [{ name: 'db-archive', effective_encryption: e }] }));
  renderWithQuery(
    <NavigationContext.Provider value={{ navigate, subPath: '' } as never}>
      <BucketEncryptionGroup bucket="db-archive" eff={e} onApplied={vi.fn()} />
    </NavigationContext.Provider>,
  );
  return navigate;
}

test('the dialog names the objects the job encrypts, that they stay readable, and the versioned warning', async () => {
  http.on(
    'POST',
    VALIDATE,
    json({
      ok: true,
      diff: { storage: { 'buckets.db-archive.encryption.mode': { before: 'none', after: 'aes256-gcm-proxy' } } },
      conversion_preview: [{ bucket: 'db-archive', objects: 1204, more: false, versioned: true }],
    }),
  );
  const user = userEvent.setup();
  renderGroup(eff());
  await user.click(screen.getByText('Encrypt with a bucket key'));
  const key = (screen.getByLabelText('Generated key') as HTMLTextAreaElement).value;
  await user.type(screen.getByLabelText('Last 6 characters of the key'), key.slice(-6));
  const review = screen.getByRole('button', { name: 'Review & apply' });
  await waitFor(() => expect(review).toBeEnabled());
  await user.click(review);

  const dialog = await screen.findByRole('dialog');
  expect(within(dialog).getByTestId('conversion-count')).toHaveTextContent(
    'The 1,204 objects already in bucket db-archive are not encrypted yet. After you apply, a re-encrypt job encrypts them in the background. They stay readable while the job runs.',
  );
  expect(within(dialog).getByTestId('conversion-versioned')).toHaveTextContent(
    /keeps old versions of bucket db-archive.*old unencrypted versions stay/,
  );
  // The old "refuse after the job" advice is gone.
  expect(dialog).not.toHaveTextContent(/Refuse unencrypted objects/);
});

/** Open the bucket dialog of a new bucket key, with `versioned` previews. */
async function openBucketDialog(versioned: boolean) {
  http.on(
    'POST',
    VALIDATE,
    json({
      ok: true,
      diff: { storage: { 'buckets.db-archive.encryption.mode': { before: 'none', after: 'aes256-gcm-proxy' } } },
      conversion_preview: [{ bucket: 'db-archive', objects: 3, more: false, versioned }],
    }),
  );
  const user = userEvent.setup();
  renderGroup(eff());
  await user.click(screen.getByText('Encrypt with a bucket key'));
  const key = (screen.getByLabelText('Generated key') as HTMLTextAreaElement).value;
  await user.type(screen.getByLabelText('Last 6 characters of the key'), key.slice(-6));
  const review = screen.getByRole('button', { name: 'Review & apply' });
  await waitFor(() => expect(review).toBeEnabled());
  await user.click(review);
  return { user, dialog: await screen.findByRole('dialog') };
}

const PURGE_HEADER = 'x-dgp-purge-plaintext-versions';

test('a versioned bucket: the purge box is unchecked, and the apply asks for no purge', async () => {
  const { user, dialog } = await openBucketDialog(true);
  const box = within(dialog).getByRole('checkbox', { name: /^Also delete the old unencrypted versions/ });
  expect(box).not.toBeChecked();
  // A destructive opt-in never takes the initial focus: one Space press
  // must not tick a permanent delete.
  expect(document.activeElement).not.toBe(box);
  expect(dialog).toHaveTextContent(/This cannot be undone/);
  // The versioning note is neutral; the box under it resolves it.
  expect(within(dialog).getByTestId('conversion-versioned')).toHaveClass('ant-typography-secondary');
  await user.click(within(dialog).getByTestId('apply-dialog-confirm'));
  await waitFor(() => expect(http.callsTo('PUT', SECTION)).toHaveLength(1));
  expect(http.callsTo('PUT', SECTION)[0].headers[PURGE_HEADER]).toBeUndefined();
});

test('a versioned bucket: a ticked purge box sends the purge header with the apply', async () => {
  const { user, dialog } = await openBucketDialog(true);
  await user.click(within(dialog).getByRole('checkbox', { name: /^Also delete the old unencrypted versions/ }));
  await user.click(within(dialog).getByTestId('apply-dialog-confirm'));
  await waitFor(() => expect(http.callsTo('PUT', SECTION)).toHaveLength(1));
  expect(http.callsTo('PUT', SECTION)[0].headers[PURGE_HEADER]).toBe('true');
});

test('the purge box never takes the focus when it mounts', () => {
  // jsdom runs no dialog focus management, so the dialog tests above only
  // show that focus is not on the box; this proves the box itself never
  // asks for it (an autoFocus here fails).
  renderWithQuery(<PurgeVersionsBox onChange={vi.fn()} />);
  const box = screen.getByRole('checkbox', { name: /^Also delete the old unencrypted versions/ });
  expect(box).not.toBeChecked();
  expect(document.activeElement).not.toBe(box);
});

test('a bucket without versions offers no purge box', async () => {
  const { dialog } = await openBucketDialog(false);
  expect(within(dialog).queryByRole('checkbox', { name: /^Also delete the old unencrypted versions/ })).toBeNull();
});

test('running: the progress of this node\'s job and a link to the run, no Resume', async () => {
  const user = userEvent.setup();
  const navigate = renderGroup(
    bucketKeyEff({ conversion: view({ job_on_this_node: { id: 7, status: 'running', percent: 42 } }) }),
  );
  const row = screen.getByTestId('conversion-status');
  expect(row).toHaveAttribute('data-state', 'running');
  // On the state line, as its continuation: one block, one hierarchy.
  expect(screen.getByText(/^Now:/)).toContainElement(row);
  expect(screen.getByText(/^Now:/)).toHaveTextContent(/^Now: .* · encrypting the existing objects, 42% · View run$/);
  expect(within(row).queryByRole('button', { name: /^Resume/ })).toBeNull();
  await user.click(within(row).getByRole('button', { name: 'View run of db-archive' }));
  expect(navigate).toHaveBeenCalledWith('/_/admin/jobs?job=maintenance%3A7');
});

test('running with no count yet says it is starting', () => {
  renderGroup(bucketKeyEff({ conversion: view({ job_on_this_node: { id: 7, status: 'queued', percent: null } }) }));
  expect(screen.getByTestId('conversion-status')).toHaveTextContent('starting to encrypt the existing objects…');
});

test('no job on this node: Resume starts the re-encrypt job of the bucket', async () => {
  const user = userEvent.setup();
  renderGroup(bucketKeyEff({ conversion: view() }));
  const row = screen.getByTestId('conversion-status');
  expect(row).toHaveAttribute('data-state', 'resume');
  expect(row).toHaveTextContent(/this proxy runs no re-encrypt job/);
  await user.click(within(row).getByRole('button', { name: 'Resume the conversion of db-archive' }));
  await waitFor(() => expect(http.callsTo('POST', REENCRYPT)).toHaveLength(1));
  expect(http.callsTo('POST', REENCRYPT)[0].body).toEqual({ kind: 'reencrypt', params: { buckets: ['db-archive'], open_window: true } });
});

test('a failed job offers Resume', () => {
  renderGroup(bucketKeyEff({ conversion: view({ job_on_this_node: { id: 7, status: 'failed', percent: null } }) }));
  const row = screen.getByTestId('conversion-status');
  expect(row).toHaveAttribute('data-state', 'resume');
  expect(row).toHaveTextContent(/stopped with failures/);
  expect(within(row).getByRole('button', { name: 'Resume the conversion of db-archive' })).toBeInTheDocument();
});

test('deadline passed: a warning that the conversion stopped before it finished, and Resume', () => {
  renderGroup(
    bucketKeyEff({ conversion: view({ open: false, job_on_this_node: { id: 7, status: 'cancelled', percent: null } }) }),
  );
  const row = screen.getByTestId('conversion-status');
  expect(row).toHaveAttribute('data-state', 'stopped');
  expect(row).toHaveTextContent('the conversion stopped before it finished');
  expect(row.querySelector('.ant-typography-warning')).not.toBeNull();
  expect(within(row).getByRole('button', { name: 'Resume the conversion of db-archive' })).toBeInTheDocument();
});

test('objects stored after the cutoff are counted, with a link to the run\'s failures', async () => {
  const user = userEvent.setup();
  const navigate = renderGroup(
    bucketKeyEff({
      conversion: view({ adopted_after_cutoff: 3, job_on_this_node: { id: 7, status: 'running', percent: 80 } }),
    }),
  );
  const row = screen.getByTestId('conversion-status');
  await user.click(within(row).getByRole('button', { name: '3 objects were stored after encryption started; they were encrypted too (see the run)' }));
  expect(navigate).toHaveBeenCalledWith('/_/admin/jobs?job=maintenance%3A7&tab=failures');
});

test('no marker: no row', () => {
  renderGroup(bucketKeyEff());
  expect(screen.queryByTestId('conversion-status')).toBeNull();
});

test('a backend card: one row per bucket in conversion', () => {
  renderWithQuery(
    <BackendEncryptionEditor
      backendName="hetzner-fsn1"
      current={{ mode: 'aes256-gcm-proxy', has_key: true, key_id: 'k', shim_active: false }}
      onApply={vi.fn()}
      conversions={[
        { bucket: 'releases', view: view({ job_on_this_node: { id: 3, status: 'running', percent: 10 } }) },
        { bucket: 'downloads', view: view({ open: false }) },
      ]}
    />,
  );
  const rows = screen.getAllByTestId('conversion-status');
  expect(rows.map((r) => r.getAttribute('data-state'))).toEqual(['running', 'stopped']);
  // The bucket is a mono label; the state a sentence-case sentence.
  expect(within(rows[0]).getByText('releases').tagName).toBe('CODE');
  expect(rows[0]).toHaveTextContent(/^releasesEncrypting the existing objects, 10%\./);
  expect(within(rows[1]).getByText('downloads').tagName).toBe('CODE');
  expect(rows[1]).toHaveTextContent(/^downloadsThe conversion stopped before it finished; .*\./);
});

test('R58-3: with a legacy key the bucket card says the waiting objects are under the old key', () => {
  renderGroup(
    bucketKeyEff({ legacy_key_id: 'old', conversion: view({ job_on_this_node: { id: 7, status: 'cancelled', percent: null } }) }),
  );
  const row = screen.getByTestId('conversion-status');
  expect(row).toHaveTextContent('the re-encrypt job was cancelled; objects under the old key stay readable while the legacy key is kept');
  expect(row).not.toHaveTextContent(/unencrypted/);
});

test('R58-3: with a legacy key the backend line says the same, also when the deadline passed', () => {
  renderWithQuery(
    <BackendEncryptionEditor
      backendName="hetzner-fsn1"
      current={{ mode: 'aes256-gcm-proxy', has_key: true, key_id: 'k', shim_active: true, legacy_key_id: 'old' }}
      onApply={vi.fn()}
      conversions={[
        { bucket: 'releases', view: view({ job_on_this_node: { id: 3, status: 'cancelled', percent: null } }) },
        { bucket: 'downloads', view: view({ open: false }) },
      ]}
    />,
  );
  const rows = screen.getAllByTestId('conversion-status');
  expect(rows[0]).toHaveTextContent('The re-encrypt job was cancelled; objects under the old key stay readable while the legacy key is kept.');
  expect(rows[1]).toHaveTextContent('The conversion stopped before it finished; objects under the old key stay readable while the legacy key is kept.');
});

test('turning on a backend key over objects names the count first; Cancel sends nothing', async () => {
  const backend = {
    name: 'hetzner-fsn1', backend_type: 's3', path: null, endpoint: 'https://fsn1.example', region: 'eu-central-1',
    force_path_style: true, has_credentials: true,
    encryption: { mode: 'none', has_key: false, shim_active: false },
  };
  http.on('GET', '/_/api/admin/config', json({ env_overrides: [], max_delta_ratio: 0.75 }));
  http.on('GET', '/_/api/admin/config/section/advanced', versioned({}));
  http.on('GET', '/_/api/admin/backends', json({ backends: [backend], default_backend: 'hetzner-fsn1' }));
  http.on('GET', '/_/api/admin/buckets', json({
    buckets: [{ name: 'releases', backend_name: 'hetzner-fsn1', effective_encryption: eff() }],
  }));
  http.on('GET', SECTION, versioned({ backends: [{ name: 'hetzner-fsn1', type: 's3' }] }));
  http.on('GET', '/_/api/admin/jobs', json({ jobs: [] }));
  http.on('POST', VALIDATE, json({
    ok: true,
    conversion_preview: [
      { bucket: 'releases', objects: 10000, more: true, versioned: false },
      { bucket: 'downloads', objects: 3, more: false, versioned: false },
    ],
  }));
  const user = userEvent.setup();
  renderWithQuery(<BackendsPanel />);
  await user.click(within(await screen.findByTestId('encryption-mode-select')).getByRole('combobox'));
  await user.click(await screen.findByText('AES-256-GCM (proxy-side)', { selector: '.ant-select-item-option-content' }));
  await user.click(screen.getByTestId('encryption-key-stored'));
  await user.click(screen.getByRole('button', { name: 'Apply encryption change' }));
  const dialog = await screen.findByRole('dialog');
  expect(dialog).toHaveTextContent('Encrypt backend hetzner-fsn1?');
  expect(within(dialog).getByTestId('conversion-count')).toHaveTextContent(
    'More than 10,003 objects already in 2 buckets (releases, downloads) are not encrypted yet. After you apply, a re-encrypt job encrypts them in the background. They stay readable while the job runs.',
  );
  await user.click(within(dialog).getByRole('button', { name: 'Cancel' }));
  await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
  expect(http.callsTo('PUT', SECTION)).toHaveLength(0);
  // The edit stays, so the operator can apply after all.
  expect(screen.getByRole('button', { name: 'Apply encryption change' })).toBeInTheDocument();
});

test('a backend over a versioned bucket: the ticked purge box sends the purge header', async () => {
  const backend = {
    name: 'hetzner-fsn1', backend_type: 's3', path: null, endpoint: 'https://fsn1.example', region: 'eu-central-1',
    force_path_style: true, has_credentials: true,
    encryption: { mode: 'none', has_key: false, shim_active: false },
  };
  http.on('GET', '/_/api/admin/config', json({ env_overrides: [], max_delta_ratio: 0.75 }));
  http.on('GET', '/_/api/admin/config/section/advanced', versioned({}));
  http.on('GET', '/_/api/admin/backends', json({ backends: [backend], default_backend: 'hetzner-fsn1' }));
  http.on('GET', '/_/api/admin/buckets', json({
    buckets: [{ name: 'releases', backend_name: 'hetzner-fsn1', effective_encryption: eff() }],
  }));
  http.on('GET', SECTION, versioned({ backends: [{ name: 'hetzner-fsn1', type: 's3' }] }));
  http.on('GET', '/_/api/admin/jobs', json({ jobs: [] }));
  http.on('POST', VALIDATE, json({
    ok: true,
    conversion_preview: [{ bucket: 'releases', objects: 5, more: false, versioned: true }],
  }));
  const user = userEvent.setup();
  renderWithQuery(<BackendsPanel />);
  await user.click(within(await screen.findByTestId('encryption-mode-select')).getByRole('combobox'));
  await user.click(await screen.findByText('AES-256-GCM (proxy-side)', { selector: '.ant-select-item-option-content' }));
  await user.click(screen.getByTestId('encryption-key-stored'));
  await user.click(screen.getByRole('button', { name: 'Apply encryption change' }));
  const dialog = await screen.findByRole('dialog');
  const box = within(dialog).getByRole('checkbox', { name: /^Also delete the old unencrypted versions/ });
  expect(box).not.toBeChecked();
  expect(document.activeElement).not.toBe(box);
  await user.click(box);
  await user.click(within(dialog).getByRole('button', { name: 'Encrypt' }));
  await waitFor(() => expect(http.callsTo('PUT', SECTION)).toHaveLength(1));
  expect(http.callsTo('PUT', SECTION)[0].headers['x-dgp-purge-plaintext-versions']).toBe('true');
});

test('a backend encryption dry run refused for storage rows asks the host first; the PUT carries all@', async () => {
  const ALL = 'all@bb';
  const row = { class: 'backend', subject: "backend 'hetzner-fsn1'", token: 'backend:hetzner-fsn1', covers: [], before: 's3 https://fsn1.example', after: 'is relocated', confirmed: false };
  const backend = {
    name: 'hetzner-fsn1', backend_type: 's3', path: null, endpoint: 'https://fsn1.example', region: 'eu-central-1',
    force_path_style: true, has_credentials: true,
    encryption: { mode: 'none', has_key: false, shim_active: false },
  };
  http.on('GET', '/_/api/admin/config', json({ env_overrides: [], max_delta_ratio: 0.75 }));
  http.on('GET', '/_/api/admin/config/section/advanced', versioned({}));
  http.on('GET', '/_/api/admin/backends', json({ backends: [backend], default_backend: 'hetzner-fsn1' }));
  http.on('GET', '/_/api/admin/buckets', json({ buckets: [{ name: 'releases', backend_name: 'hetzner-fsn1', effective_encryption: eff() }] }));
  http.on('GET', SECTION, versioned({ backends: [{ name: 'hetzner-fsn1', type: 's3' }] }));
  http.on('GET', '/_/api/admin/jobs', json({ jobs: [] }));
  http.on('POST', VALIDATE, (req) => () =>
    req.headers['x-dgp-confirm-storage-change'] === ALL
      ? json({ ok: true, conversion_preview: [{ bucket: 'releases', objects: 5, more: false, versioned: false }] })
      : json({ ok: false, error: 'config refused', storage_changes: [row], storage_confirm_all: ALL }, 422));
  const user = userEvent.setup();
  renderWithQuery(<><BackendsPanel /><StorageConfirmHost /></>);
  await user.click(within(await screen.findByTestId('encryption-mode-select')).getByRole('combobox'));
  await user.click(await screen.findByText('AES-256-GCM (proxy-side)', { selector: '.ant-select-item-option-content' }));
  await user.click(screen.getByTestId('encryption-key-stored'));
  await user.click(screen.getByRole('button', { name: 'Apply encryption change' }));
  const ask = await screen.findByRole('dialog', { name: 'Stored Objects Not Served' });
  await user.click(within(ask).getByRole('checkbox', { name: /is relocated/ }));
  await user.click(within(ask).getByRole('button', { name: 'Apply' }));
  const dialog = await screen.findByRole('dialog', { name: 'Encrypt backend hetzner-fsn1?' });
  await user.click(within(dialog).getByRole('button', { name: 'Encrypt' }));
  await waitFor(() => expect(http.callsTo('PUT', SECTION)).toHaveLength(1));
  expect(http.callsTo('POST', VALIDATE).map((c) => c.headers['x-dgp-confirm-storage-change'])).toEqual([undefined, ALL]);
  expect(http.callsTo('PUT', SECTION)[0].headers['x-dgp-confirm-storage-change']).toBe(ALL);
});

test('a backend encryption dry run refused for a downgrade: Cancel in the host writes nothing and asks no second time', async () => {
  const DOWN = { subject: 'releases', token: 'releases', kind: 'bucket', name: 'releases', before: 'aes' };
  const backend = {
    name: 'hetzner-fsn1', backend_type: 's3', path: null, endpoint: 'https://fsn1.example', region: 'eu-central-1',
    force_path_style: true, has_credentials: true,
    encryption: { mode: 'none', has_key: false, shim_active: false },
  };
  http.on('GET', '/_/api/admin/config', json({ env_overrides: [], max_delta_ratio: 0.75 }));
  http.on('GET', '/_/api/admin/config/section/advanced', versioned({}));
  http.on('GET', '/_/api/admin/backends', json({ backends: [backend], default_backend: 'hetzner-fsn1' }));
  http.on('GET', '/_/api/admin/buckets', json({ buckets: [{ name: 'releases', backend_name: 'hetzner-fsn1', effective_encryption: eff() }] }));
  http.on('GET', SECTION, versioned({ backends: [{ name: 'hetzner-fsn1', type: 's3' }] }));
  http.on('GET', '/_/api/admin/jobs', json({ jobs: [] }));
  http.on('POST', VALIDATE, json({ ok: false, error: 'config refused', encryption_downgrades: [DOWN] }, 422));
  http.on('PUT', SECTION, json({ ok: false, error: 'config refused', encryption_downgrades: [DOWN] }, 422));
  const user = userEvent.setup();
  renderWithQuery(<><BackendsPanel /><StorageConfirmHost /></>);
  await user.click(within(await screen.findByTestId('encryption-mode-select')).getByRole('combobox'));
  await user.click(await screen.findByText('AES-256-GCM (proxy-side)', { selector: '.ant-select-item-option-content' }));
  await user.click(screen.getByTestId('encryption-key-stored'));
  await user.click(screen.getByRole('button', { name: 'Apply encryption change' }));
  const ask = await screen.findByRole('dialog', { name: 'Encryption turns off' });
  await user.click(within(ask).getByRole('button', { name: 'Cancel' }));
  await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
  await new Promise((r) => setTimeout(r, 50));
  expect(screen.queryByRole('dialog')).toBeNull();
  expect(http.callsTo('PUT', SECTION)).toHaveLength(0);
  expect(http.callsTo('POST', VALIDATE)).toHaveLength(1);
});

/** The visual review's bug: a job that finished left "encrypting…" on the
 *  card until a reload. The refetch itself runs on fake timers in
 *  useBucketOrigins.polling.test.tsx; here, the card follows a new
 *  answer: the status goes away when the conversion ends. */
test('a running conversion goes away from the card when the list says it ended', () => {
  const running = bucketKeyEff({ conversion: view({ job_on_this_node: { id: 7, status: 'running', percent: null } }) });
  const { rerender } = renderWithQuery(
    <NavigationContext.Provider value={{ navigate: vi.fn(), subPath: '' } as never}>
      <BucketEncryptionGroup bucket="db-archive" eff={running} onApplied={vi.fn()} />
    </NavigationContext.Provider>,
  );
  expect(screen.getByTestId('conversion-status')).toHaveAttribute('data-state', 'running');
  rerender(
    <NavigationContext.Provider value={{ navigate: vi.fn(), subPath: '' } as never}>
      <BucketEncryptionGroup bucket="db-archive" eff={bucketKeyEff()} onApplied={vi.fn()} />
    </NavigationContext.Provider>,
  );
  expect(screen.queryByTestId('conversion-status')).toBeNull();
  expect(screen.getByText(/^Now:/)).toHaveTextContent(/^Now: .*\.$/);
});

// ---------------------------------------------------------------------------
// Review of 2026-10-31 (one test per confirmed finding).

/** The date as the UI writes it ("readable until <date>"). */
function untilDate(seconds: number): string {
  return formatDateTime(seconds * 1000);
}

/** Finding 1: an env var sets the key, so the encryption is read-only; a
 *  Resume is a job request, not a config write, and stays. */
test('review 1: a bucket whose key comes from an env var keeps Resume', () => {
  renderGroup(bucketKeyEff({ key_env: 'DGP_BUCKET_DB_ARCHIVE_KEY', conversion: view({ open: false }) }));
  expect(screen.getByTestId('conversion-status')).toHaveAttribute('data-state', 'stopped');
  expect(screen.getByRole('button', { name: /^Resume/ })).toBeInTheDocument();
});

test('review 1: a backend whose key comes from an env var keeps Resume', () => {
  renderWithQuery(
    <BackendEncryptionEditor
      backendName="hetzner-fsn1"
      current={{ mode: 'aes256-gcm-proxy', has_key: true, key_id: 'k', shim_active: false }}
      onApply={vi.fn()}
      readOnly
      conversions={[{ bucket: 'releases', view: view() }]}
    />,
  );
  expect(screen.getByRole('button', { name: /^Resume/ })).toBeInTheDocument();
});

/** Finding 2: Resume of a versioned bucket asks about the old versions
 *  and sends the choice; elsewhere it stays one click. */
test('review 2: Resume of a versioned bucket asks about the old versions and sends the choice', async () => {
  const user = userEvent.setup();
  renderGroup(bucketKeyEff({ conversion: view({ versioned: true }) }));
  await user.click(screen.getByRole('button', { name: /^Resume/ }));
  const dialog = await screen.findByRole('dialog');
  const box = within(dialog).getByRole('checkbox', { name: /^Also delete the old unencrypted versions/ });
  expect(box).not.toBeChecked();
  expect(document.activeElement).not.toBe(box);
  expect(http.callsTo('POST', REENCRYPT)).toHaveLength(0);
  await user.click(box);
  await user.click(within(dialog).getByRole('button', { name: 'Resume' }));
  await waitFor(() => expect(http.callsTo('POST', REENCRYPT)).toHaveLength(1));
  expect(http.callsTo('POST', REENCRYPT)[0].body).toEqual({ kind: 'reencrypt', params: { buckets: ['db-archive'], purge_plaintext_versions: true, open_window: true } });
});

test('review 2: Resume of a bucket without versions is one click', async () => {
  const user = userEvent.setup();
  renderGroup(bucketKeyEff({ conversion: view({ versioned: false }) }));
  await user.click(screen.getByRole('button', { name: /^Resume/ }));
  await waitFor(() => expect(http.callsTo('POST', REENCRYPT)).toHaveLength(1));
  expect(screen.queryByRole('dialog')).toBeNull();
  expect(http.callsTo('POST', REENCRYPT)[0].body).toEqual({ kind: 'reencrypt', params: { buckets: ['db-archive'], open_window: true } });
});

/** ARCH F-03: a failed versioning read is not "no versions": Resume shows
 *  the error and asks the purge question anyway. */
test('a failed versioning read: Resume shows the error and asks about the old versions', async () => {
  const user = userEvent.setup();
  renderGroup(bucketKeyEff({ conversion: view({ versioned: false, versioning_error: 'SlowDown: reduce your request rate' }) }));
  await user.click(screen.getByRole('button', { name: /^Resume/ }));
  const dialog = await screen.findByRole('dialog');
  expect(dialog).toHaveTextContent('SlowDown: reduce your request rate');
  const box = within(dialog).getByRole('checkbox', { name: /^Also delete the old unencrypted versions/ });
  expect(box).not.toBeChecked();
  await user.click(within(dialog).getByRole('button', { name: 'Resume' }));
  await waitFor(() => expect(http.callsTo('POST', REENCRYPT)).toHaveLength(1));
  expect(http.callsTo('POST', REENCRYPT)[0].body).toEqual({ kind: 'reencrypt', params: { buckets: ['db-archive'], open_window: true } });
});

/** Finding 4: the versioning note shows once, in plain words. */
test('review 4: the bucket dialog shows the versioning note once, with no header name', async () => {
  const server =
    "bucket 'db-archive' keeps old versions on its backend (versioning is enabled or suspended): the job converts the current objects, and their plaintext versions stay on the backend as noncurrent versions, unless the write asks the job to delete them (the header X-DGP-Purge-Plaintext-Versions: true, or the box in the admin UI's dialog). A deleted version cannot be restored";
  http.on('POST', VALIDATE, json({
    ok: true,
    warnings: [server, 'another warning'],
    diff: { storage: { 'buckets.db-archive.encryption.mode': { before: 'none', after: 'aes256-gcm-proxy' } } },
    conversion_preview: [{ bucket: 'db-archive', objects: 3, more: false, versioned: true }],
  }));
  const user = userEvent.setup();
  renderGroup(eff());
  await user.click(screen.getByText('Encrypt with a bucket key'));
  const key = (screen.getByLabelText('Generated key') as HTMLTextAreaElement).value;
  await user.type(screen.getByLabelText('Last 6 characters of the key'), key.slice(-6));
  const review = screen.getByRole('button', { name: 'Review & apply' });
  await waitFor(() => expect(review).toBeEnabled());
  await user.click(review);
  const dialog = await screen.findByRole('dialog');
  expect(within(dialog).getAllByText(/keeps old versions/)).toHaveLength(1);
  expect(dialog).not.toHaveTextContent(/X-DGP-/);
  // Other warnings stay.
  expect(dialog).toHaveTextContent('another warning');
});

/** Finding 6: a cancelled job is not a failure; the count of objects
 *  stored after the start shows also when the job ran on another node. */
test('review 6: a cancelled job reads as cancelled, not as failures', () => {
  renderGroup(bucketKeyEff({ conversion: view({ job_on_this_node: { id: 7, status: 'cancelled', percent: 40 } }) }));
  const row = screen.getByTestId('conversion-status');
  expect(row).toHaveTextContent(/re-encrypt job was cancelled/);
  expect(row).not.toHaveTextContent(/failures/);
});

test('review 6: objects stored after encryption started are counted when the job ran elsewhere', () => {
  renderGroup(bucketKeyEff({ conversion: view({ adopted_after_cutoff: 5 }) }));
  const row = screen.getByTestId('conversion-status');
  expect(row).toHaveTextContent('5 objects were stored after encryption started; they were encrypted too');
  // No run here to link to.
  expect(within(row).queryByRole('button', { name: /stored after/ })).toBeNull();
});

/** Finding 7: unique names for per-bucket buttons, the date in the text,
 *  plain words, and the purge box's help tied to it. */
test('review 7: per-bucket buttons on the backend card have unique accessible names', () => {
  renderWithQuery(
    <BackendEncryptionEditor
      backendName="hetzner-fsn1"
      current={{ mode: 'aes256-gcm-proxy', has_key: true, key_id: 'k', shim_active: false }}
      onApply={vi.fn()}
      conversions={[
        { bucket: 'releases', view: view({ job_on_this_node: { id: 3, status: 'failed', percent: 10 } }) },
        { bucket: 'downloads', view: view({ job_on_this_node: { id: 4, status: 'failed', percent: 10 } }) },
      ]}
    />,
  );
  expect(screen.getByRole('button', { name: 'Resume the conversion of releases' })).toBeInTheDocument();
  expect(screen.getByRole('button', { name: 'Resume the conversion of downloads' })).toBeInTheDocument();
  expect(screen.getByRole('button', { name: 'View run of releases' })).toBeInTheDocument();
  expect(screen.getByRole('button', { name: 'View run of downloads' })).toBeInTheDocument();
});

test('review 7: the deadline is in the visible text, with no jargon', () => {
  renderGroup(bucketKeyEff({ conversion: view() }));
  const row = screen.getByTestId('conversion-status');
  expect(row).toHaveTextContent(`unencrypted objects stay readable until ${untilDate(1_793_604_800)}`);
  expect(row).not.toHaveTextContent(/window|cutoff|this instance/);
});

test('review 7: the purge box help is its description', () => {
  renderWithQuery(<PurgeVersionsBox onChange={vi.fn()} />);
  const box = screen.getByRole('checkbox', { name: /^Also delete the old unencrypted versions/ });
  expect(box).toHaveAccessibleDescription(/This cannot be undone/);
});
