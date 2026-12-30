// Migrate Bucket on the new interface: the same request as the classic dialog, the confirmations, refusals and the job group.
import { fireEvent, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { RouterProvider } from 'react-aria-components';
import { beforeEach, describe, expect, test, vi } from 'vitest';
import type { EffectiveEncryption } from '../adminApi';
import MigrateBucketModal from '../components/MigrateBucketModal';
import { ToastProvider } from '../kit/Toast';
import { BucketDetail } from '../next/BucketsPage';
import { bucketKeyEff, eff, inheritedAesEff } from '../test/encryption';
import { gone, json, mockFetch, type RecordedRequest } from '../test/fetchMock';
import { renderWithQuery } from '../test/render';

const PLAIN = { mode: 'none', has_key: false, shim_active: false };
const AES = { mode: 'aes256-gcm-proxy', has_key: true, key_id: 'k1', shim_active: false };
const JOBS = '/_/api/admin/jobs';
const NOW = 1_760_000_000;

let http: ReturnType<typeof mockFetch>;
let jobs: object[];

function backend(name: string, encryption: object, health: object = { status: 'healthy' }) {
  return { name, backend_type: 'filesystem', path: null, endpoint: null, region: null, force_path_style: null, has_credentials: false, encryption, health: { probed_at: NOW, ...health } };
}

function serve(backends: object[], effective: EffectiveEncryption, readOnly: string | null = null) {
  http.on('GET', '/_/api/admin/backends', json({ default_backend: 'hetzner-fsn1', backends }));
  http.on('GET', '/_/api/admin/buckets', json({ buckets: [{ name: 'releases', backend_name: 'hetzner-fsn1', effective_encryption: effective, read_only: readOnly }] }));
}

function migrateRow(over: object = {}) {
  return {
    id: 'maintenance:7', kind: 'migrate', name: 'releases', scope: { bucket: 'releases', target: 'local-disk' }, trigger: 'oneoff',
    status: 'running', phase: 'copy', percent: 40, progress: { processed: 40, total: 100, bytes: 0, failed: 0, skipped: 0 }, detail: {}, ...over,
  };
}

beforeEach(() => {
  http = mockFetch();
  jobs = [];
  http.on('GET', '/_/api/admin/config', json({ env_overrides: [], max_delta_ratio: 0.75, default_backend: 'hetzner-fsn1', backends: [], bucket_policies: {} }));
  http.on('GET', '/_/api/admin/usage', json({ buckets: [{ bucket: 'releases', logical_bytes: 4 * 1024 ** 3, stored_bytes: 1024 ** 3, object_count: 12, savings_percentage: 75, last_scan_at: null, never_scanned: true, scan: null, running: null }] }));
  http.on('GET', '/_/api/admin/encryption-witness', json(null));
  http.on('GET', JOBS, () => json({ jobs }));
  http.on('GET', '/_/api/admin/jobs/bucket/releases', json({ active: null, writes_blocked: true }));
  http.on('POST', JOBS, json({ job_id: 7, id: 'maintenance:7', bucket: 'releases', from_backend: 'hetzner-fsn1', to_backend: 'local-disk' }, 202));
});

const page = () =>
  renderWithQuery(
    <RouterProvider navigate={vi.fn()}>
      <ToastProvider>
        <BucketDetail name="releases" navigate={vi.fn()} onSessionExpired={vi.fn()} />
      </ToastProvider>
    </RouterProvider>,
  );

async function openDialog() {
  const user = userEvent.setup();
  page();
  await user.click(await screen.findByRole('button', { name: 'Migrate Bucket…' }));
  return { user, dialog: await screen.findByRole('dialog', { name: 'Migrate Bucket releases' }) };
}

const starts = () => http.callsTo('POST', JOBS);
const wire = (r: RecordedRequest) => ({ body: r.body, downgrade: r.headers['x-dgp-confirm-encryption-downgrade'] ?? null });

/** The classic dialog's request for the same choices, for a side-by-side compare. */
async function classicRequest(pick: { target: RegExp; ack?: boolean; deleteSource?: boolean; mirror?: boolean }) {
  const { unmount } = renderWithQuery(<MigrateBucketModal open bucket="releases" onClose={() => {}} />);
  const combo = await screen.findByRole('combobox');
  await waitFor(() => expect(combo.closest('.ant-select-disabled')).toBeNull());
  fireEvent.mouseDown(combo);
  fireEvent.click(await screen.findByText(pick.target));
  if (pick.ack) fireEvent.click(screen.getByRole('checkbox', { name: /stored unencrypted on/ }));
  if (pick.deleteSource) fireEvent.click(screen.getByRole('checkbox', { name: /Delete source objects/ }));
  if (pick.mirror) fireEvent.click(screen.getByRole('checkbox', { name: /exact mirror/ }));
  fireEvent.click(screen.getByRole('button', { name: 'Start migration' }));
  await waitFor(() => expect(starts()).toHaveLength(1));
  const req = starts()[0];
  unmount();
  http.calls.splice(0);
  return wire(req);
}

describe('the request equals the classic dialog’s', () => {
  test.each([
    { name: 'plain move', backends: () => [backend('hetzner-fsn1', PLAIN), backend('local-disk', PLAIN)], effective: () => eff(), ack: false, deleteSource: false, mirror: false },
    { name: 'downgrade, acknowledged', backends: () => [backend('hetzner-fsn1', AES), backend('local-disk', PLAIN)], effective: () => inheritedAesEff('hetzner-fsn1', 'k1'), ack: true, deleteSource: false, mirror: false },
    { name: 'delete source and mirror', backends: () => [backend('hetzner-fsn1', PLAIN), backend('local-disk', PLAIN)], effective: () => eff(), ack: false, deleteSource: true, mirror: true },
    { name: 'own key onto plaintext', backends: () => [backend('hetzner-fsn1', AES), backend('local-disk', PLAIN)], effective: () => bucketKeyEff(), ack: false, deleteSource: false, mirror: false },
  ])('$name', async (c) => {
    serve(c.backends(), c.effective());
    const classic = await classicRequest({ target: /^local-disk \(filesystem\)/, ack: c.ack, deleteSource: c.deleteSource, mirror: c.mirror });
    const { user, dialog } = await openDialog();
    await user.click(within(dialog).getByRole('radio', { name: /^local-disk/ }));
    if (c.ack) await user.click(within(dialog).getByRole('checkbox', { name: /copies on local-disk are stored unencrypted/ }));
    if (c.deleteSource) await user.click(within(dialog).getByRole('checkbox', { name: /Delete the source objects/ }));
    if (c.mirror) await user.click(within(dialog).getByRole('checkbox', { name: /exact mirror/ }));
    await user.click(within(dialog).getByRole('button', { name: 'Migrate Bucket' }));
    await waitFor(() => expect(starts()).toHaveLength(1));
    expect(wire(starts()[0])).toEqual(classic);
  });
});

describe('Migrate Bucket', () => {
  test('R55-1 a target backend that another admin removed closes the dialog with "This backend no longer exists."', async () => {
    serve([backend('hetzner-fsn1', PLAIN), backend('local-disk', PLAIN)], eff());
    http.on('POST', JOBS, gone('backend'));
    const { user, dialog } = await openDialog();
    await user.click(within(dialog).getByRole('radio', { name: /^local-disk/ }));
    await user.click(within(dialog).getByRole('button', { name: 'Migrate Bucket' }));
    expect(await screen.findByText('This backend no longer exists.')).toBeInTheDocument();
    await waitFor(() => expect(screen.queryByRole('dialog', { name: 'Migrate Bucket releases' })).toBeNull());
    expect(starts()).toHaveLength(1);
  });

  test('a downgrade cannot be sent without the acknowledgement; the button is destructive and Enter does not run it', async () => {
    serve([backend('hetzner-fsn1', AES), backend('local-disk', PLAIN)], inheritedAesEff('hetzner-fsn1', 'k1'));
    const { user, dialog } = await openDialog();
    await user.click(within(dialog).getByRole('radio', { name: /^local-disk/ }));
    expect(within(dialog).getByText(/written as plaintext/)).toBeInTheDocument();
    const go = within(dialog).getByRole('button', { name: 'Migrate Bucket' });
    expect(go).toBeDisabled();
    fireEvent.submit(dialog.querySelector('form') as HTMLFormElement);
    await user.click(within(dialog).getByRole('checkbox', { name: /copies on local-disk are stored unencrypted/ }));
    expect(go).toBeEnabled();
    expect(go.className).toMatch(/destructive/);
    await user.keyboard('{Enter}');
    expect(starts()).toHaveLength(0);
  });

  test('the downgrade acknowledgement follows the delete switch', async () => {
    serve([backend('hetzner-fsn1', AES), backend('local-disk', PLAIN)], inheritedAesEff('hetzner-fsn1', 'k1'));
    const { user, dialog } = await openDialog();
    await user.click(within(dialog).getByRole('radio', { name: /^local-disk/ }));
    const ack = () => within(dialog).getByRole('checkbox', { name: /copies on local-disk are stored unencrypted/ });
    expect(ack().closest('label')).toHaveTextContent('The encrypted originals stay on hetzner-fsn1');
    await user.click(within(dialog).getByRole('checkbox', { name: /Delete the source objects/ }));
    expect(ack().closest('label')).toHaveTextContent('the job deletes the encrypted originals on hetzner-fsn1: only the plaintext copies stay');
    expect(dialog).not.toHaveTextContent('keep their encryption');
    expect(dialog).toHaveTextContent('After a failure the copies can stay on the target');
  });

  test('a gated target cannot be chosen and says why', async () => {
    serve([backend('hetzner-fsn1', PLAIN), backend('local-disk', PLAIN, { status: 'unreachable', detail: 'refused' })], eff());
    const { dialog } = await openDialog();
    expect(within(dialog).getByRole('radio', { name: /^local-disk/ })).toBeDisabled();
    expect(within(dialog).getByText(/Unavailable: unreachable/)).toBeInTheDocument();
    expect(within(dialog).getByRole('button', { name: 'Migrate Bucket' })).toBeDisabled();
  });

  test('a double press sends one request', async () => {
    serve([backend('hetzner-fsn1', PLAIN), backend('local-disk', PLAIN)], eff());
    let release: () => void = () => {};
    http.on('POST', JOBS, () => new Promise<Response>((r) => { release = () => r(json({ job_id: 7, id: 'maintenance:7' }, 202)); }));
    const { user, dialog } = await openDialog();
    await user.click(within(dialog).getByRole('radio', { name: /^local-disk/ }));
    const go = within(dialog).getByRole('button', { name: 'Migrate Bucket' });
    await user.click(go);
    await user.click(go);
    await user.keyboard('{Enter}');
    expect(starts()).toHaveLength(1);
    expect(within(dialog).getByText('Starting the migration…')).toBeInTheDocument();
    jobs = [migrateRow({ status: 'queued', phase: 'stage', percent: null })];
    release();
    expect(await screen.findByText('Migration of releases to local-disk started')).toBeInTheDocument();
    expect(screen.queryByRole('dialog', { name: /Migrate Bucket/ })).toBeNull();
    expect(await screen.findByRole('heading', { name: 'Migration to local-disk' })).toBeInTheDocument();
  });

  test('a refusal stays in the dialog in its words; nothing changes on the page', async () => {
    serve([backend('hetzner-fsn1', PLAIN), backend('local-disk', PLAIN)], eff());
    http.on('POST', JOBS, json({ error: "destination bucket 'releases' on backend 'local-disk' already holds 3 object(s). Start the move again with \"Make the destination an exact mirror\" (API: \"target\": \"mirror\")." }, 409));
    const { user, dialog } = await openDialog();
    await user.click(within(dialog).getByRole('radio', { name: /^local-disk/ }));
    await user.click(within(dialog).getByRole('button', { name: 'Migrate Bucket' }));
    const alert = await within(dialog).findByRole('alert');
    expect(alert).toHaveTextContent('The migration did not start');
    expect(alert).toHaveTextContent('Make the destination an exact mirror of the source');
    expect(alert).not.toHaveTextContent('API:');
    expect(alert).toHaveTextContent('To go on, turn on “Make the destination an exact mirror of the source” in Options');
    expect(within(dialog).getByRole('button', { name: 'Migrate Bucket' })).toBeEnabled();
    expect(screen.queryByRole('heading', { name: /Migration to/ })).toBeNull();
  });

  test('a dropped connection says so; a second try sends again', async () => {
    serve([backend('hetzner-fsn1', PLAIN), backend('local-disk', PLAIN)], eff());
    http.on('POST', JOBS, () => Promise.reject(new TypeError('Failed to fetch')));
    const { user, dialog } = await openDialog();
    await user.click(within(dialog).getByRole('radio', { name: /^local-disk/ }));
    await user.click(within(dialog).getByRole('button', { name: 'Migrate Bucket' }));
    expect(await within(dialog).findByRole('alert')).toBeInTheDocument();
    await user.click(within(dialog).getByRole('button', { name: 'Migrate Bucket' }));
    await waitFor(() => expect(starts()).toHaveLength(2));
  });
});

describe('the job group', () => {
  test('a running migration shows its state and progress; Migrate waits; Stop asks with the words of the Jobs page and sends the cancel', async () => {
    serve([backend('hetzner-fsn1', PLAIN), backend('local-disk', PLAIN)], eff());
    jobs = [migrateRow()];
    http.on('POST', '/_/api/admin/jobs/maintenance%3A7/cancel', json({ ok: true }));
    const user = userEvent.setup();
    page();
    expect(await screen.findByRole('heading', { name: 'Migration to local-disk' })).toBeInTheDocument();
    expect(screen.getByText('Running: copying')).toBeInTheDocument();
    expect(screen.getByText('40 / 100 objects')).toBeInTheDocument();
    expect(screen.getByRole('progressbar', { name: 'Migration to local-disk progress' })).toHaveAttribute('value', '40');
    const migrate = screen.getByRole('button', { name: 'Migrate Bucket…' });
    expect(migrate).toBeDisabled();
    expect(migrate).toHaveAccessibleDescription(/A job runs on this bucket/);
    await user.click(screen.getByRole('button', { name: 'Stop Migration…' }));
    const ask = await screen.findByRole('alertdialog', { name: 'Stop the Migration of releases?' });
    expect(ask).toHaveTextContent('the proxy deletes the copies this job made on backend local-disk');
    await user.click(within(ask).getByRole('button', { name: 'Stop Migration' }));
    await waitFor(() => expect(http.callsTo('POST', '/_/api/admin/jobs/maintenance%3A7/cancel')).toHaveLength(1));
  });

  test('any one-off job on the bucket shows, and Migrate waits for it', async () => {
    serve([backend('hetzner-fsn1', PLAIN), backend('local-disk', PLAIN)], eff());
    jobs = [migrateRow({ id: 'maintenance:8', kind: 'copy', scope: { bucket: 'releases' }, phase: null })];
    page();
    expect(await screen.findByRole('heading', { level: 2, name: 'Copy' })).toBeInTheDocument();
    const migrate = screen.getByRole('button', { name: 'Migrate Bucket…' });
    expect(migrate).toBeDisabled();
    expect(migrate).toHaveAccessibleDescription(/A job runs on this bucket/);
    expect(screen.getByRole('button', { name: 'Stop Job…' })).toBeInTheDocument();
  });

  test('a failed jobs poll: the page says the status is not current, not the old progress as live', async () => {
    serve([backend('hetzner-fsn1', PLAIN), backend('local-disk', PLAIN)], eff());
    jobs = [migrateRow()];
    page();
    expect(await screen.findByRole('progressbar', { name: 'Migration to local-disk progress' })).toBeInTheDocument();
    http.on('GET', JOBS, () => Promise.reject(new TypeError('Failed to fetch')));
    // The poll runs every 2 s while a job is active.
    expect(await screen.findByText('Not current')).toBeInTheDocument();
    expect(screen.queryByRole('progressbar')).toBeNull();
    expect(screen.getByText(/This status is not current: the proxy did not answer\. The page tries again\. Last known: Running: copying, 40 \/ 100 objects/)).toBeInTheDocument();
  });

  test('a migration that ended in a failure says how, with the server’s reason', async () => {
    serve([backend('hetzner-fsn1', PLAIN), backend('local-disk', PLAIN)], eff());
    jobs = [migrateRow({ status: 'failed', phase: 'copy', finished_at: NOW, last_error: 'copy of obj-1 failed: disk full' })];
    page();
    expect(await screen.findByRole('heading', { name: 'Last Job' })).toBeInTheDocument();
    expect(screen.getByText('Failed')).toBeInTheDocument();
    expect(screen.getByText('Copy of obj-1 failed: disk full')).toBeInTheDocument();
    expect(screen.getByRole('button', { name: 'Migrate Bucket…' })).toBeEnabled();
  });

  test('one backend: no Migrate Bucket', async () => {
    serve([backend('hetzner-fsn1', PLAIN)], eff());
    page();
    await screen.findByRole('heading', { name: 'Storage' });
    expect(screen.queryByRole('button', { name: 'Migrate Bucket…' })).toBeNull();
  });
});
