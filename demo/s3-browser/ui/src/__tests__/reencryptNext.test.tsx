// Re-Encrypt Bucket on the new interface: the classic one-bucket request, refusals in the dialog, one request per press.
import { fireEvent, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { RouterProvider } from 'react-aria-components';
import { beforeEach, describe, expect, test, vi } from 'vitest';
import type { EffectiveEncryption } from '../adminApi';
import ReencryptProposalModal from '../components/ReencryptProposalModal';
import { ToastProvider } from '../kit/Toast';
import { BucketDetail } from '../next/BucketsPage';
import { bucketKeyEff, eff } from '../test/encryption';
import { json, mockFetch } from '../test/fetchMock';
import { renderWithQuery } from '../test/render';
import { REENCRYPT_CHANGE } from '../reencryptWords';
import { wholeText } from '../test/wholeText';

const JOBS = '/_/api/admin/jobs';
let http: ReturnType<typeof mockFetch>;
let jobs: object[];

function serve(effective: EffectiveEncryption) {
  http.on('GET', '/_/api/admin/buckets', json({ buckets: [{ name: 'releases', backend_name: 'hetzner-fsn1', effective_encryption: effective, read_only: null }] }));
}

beforeEach(() => {
  http = mockFetch();
  jobs = [];
  http.on('GET', '/_/api/admin/config', json({ env_overrides: [], max_delta_ratio: 0.75, default_backend: 'hetzner-fsn1', backends: [], bucket_policies: {} }));
  http.on('GET', '/_/api/admin/usage', json({ buckets: [] }));
  http.on('GET', '/_/api/admin/encryption-witness', json(null));
  http.on('GET', '/_/api/admin/backends', json({ default_backend: 'hetzner-fsn1', backends: [] }));
  http.on('GET', JOBS, () => json({ jobs }));
  http.on('GET', '/_/api/admin/jobs/bucket/releases', json({ active: null, writes_blocked: true }));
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
  await user.click(await screen.findByRole('button', { name: 'Re-Encrypt Bucket…' }));
  return { user, dialog: await screen.findByRole('dialog', { name: 'Re-Encrypt Bucket releases' }) };
}

const starts = () => http.callsTo('POST', JOBS);
const started = () => json({ started: [{ bucket: 'releases', job_id: 9 }], errors: [] }, 202);

describe('Re-Encrypt Bucket', () => {
  test('sends the classic request for one bucket', async () => {
    serve(bucketKeyEff({ legacy_key_id: 'old' }));
    http.on('POST', JOBS, started);
    const { unmount } = renderWithQuery(<ReencryptProposalModal open transition="rotate" buckets={['releases']} onClose={() => {}} />);
    fireEvent.click(await screen.findByRole('button', { name: /Start now \(1 bucket\)/ }));
    await waitFor(() => expect(starts()).toHaveLength(1));
    const classic = starts()[0];
    unmount();

    const { user, dialog } = await openDialog();
    expect(within(dialog).getByText(/Objects stored before stay encrypted under the older key/)).toBeInTheDocument();
    await user.click(within(dialog).getByRole('button', { name: 'Re-Encrypt Bucket' }));
    await waitFor(() => expect(starts()).toHaveLength(2));
    const next = starts()[1];
    expect(next.body).toEqual(classic.body);
    expect(next.body).toEqual({ kind: 'reencrypt', params: { buckets: ['releases'] } });
    expect(Object.keys(next.headers).filter((h) => h.startsWith('x-dgp-'))).toEqual([]);
    expect(await screen.findByText('Re-encryption of releases started')).toBeInTheDocument();
    await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
  });

  test('a double press sends one request', async () => {
    serve(bucketKeyEff());
    let release!: () => void;
    http.on('POST', JOBS, () => new Promise<Response>((r) => { release = () => r(started()); }));
    const { user, dialog } = await openDialog();
    const press = within(dialog).getByRole('button', { name: 'Re-Encrypt Bucket' });
    await user.click(press);
    await user.click(press);
    await user.keyboard('{Enter}');
    expect(await within(dialog).findByText(wholeText('Starting the re-encryption…'))).toBeInTheDocument();
    expect(starts()).toHaveLength(1);
    release();
    await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
    expect(starts()).toHaveLength(1);
  });

  test('a refusal (409, no atomic writes) stays in the dialog in the server words', async () => {
    serve(bucketKeyEff());
    http.on('POST', JOBS, json({ started: [], errors: [{ bucket: 'releases', error: 'backend hetzner-fsn1 has no atomic writes', atomic_writes: { backend: 'hetzner-fsn1' } }] }, 409));
    const { user, dialog } = await openDialog();
    await user.click(within(dialog).getByRole('button', { name: 'Re-Encrypt Bucket' }));
    expect(await within(dialog).findByRole('alert')).toHaveTextContent('The re-encryption did not start. Backend hetzner-fsn1 has no atomic writes');
    expect(screen.getByRole('dialog')).toBeInTheDocument();
    // A second press sends again: the first did not start anything.
    await user.click(within(dialog).getByRole('button', { name: 'Re-Encrypt Bucket' }));
    await waitFor(() => expect(starts()).toHaveLength(2));
  });

  test('the refusal for missing atomic writes keeps its doc link, as on the classic page', async () => {
    serve(bucketKeyEff());
    const url = 'https://deltaglider.com/docs/reference/atomic-writes';
    http.on('POST', JOBS, json({ started: [], errors: [{ bucket: 'releases', error: `Backend hetzner-fsn1 has no atomic writes. See ${url}`, atomic_writes: { backend: 'hetzner-fsn1' } }] }, 409));
    const { user, dialog } = await openDialog();
    await user.click(within(dialog).getByRole('button', { name: 'Re-Encrypt Bucket' }));
    const alert = await within(dialog).findByRole('alert');
    const link = within(alert).getByRole('link');
    expect(link).toHaveAttribute('target', '_blank');
    expect(link.getAttribute('href')).toBeTruthy();
    expect(alert).toHaveTextContent('The re-encryption did not start. Backend hetzner-fsn1 has no atomic writes. See');
  });

  test('a dropped connection says so and keeps the dialog', async () => {
    serve(bucketKeyEff());
    http.on('POST', JOBS, () => Promise.reject(new TypeError('Failed to fetch')));
    const { user, dialog } = await openDialog();
    await user.click(within(dialog).getByRole('button', { name: 'Re-Encrypt Bucket' }));
    expect(await within(dialog).findByRole('alert')).toBeInTheDocument();
    expect(screen.queryByText(/started$/)).toBeNull();
  });

  test('a decrypt warns about the write gate', async () => {
    serve(eff({ source: 'bucket', reencrypt: true, legacy_key_id: 'old' }));
    const { dialog } = await openDialog();
    expect(within(dialog).getByText(/uploads and deletes get a temporary 503/)).toBeInTheDocument();
  });

  test('not offered when the server says the job has nothing to change; disabled while a job runs', async () => {
    serve(eff());
    const { unmount } = page();
    await screen.findByRole('heading', { level: 1, name: 'releases' });
    await waitFor(() => expect(http.callsTo('GET', JOBS).length).toBeGreaterThan(0));
    expect(screen.queryByRole('button', { name: 'Re-Encrypt Bucket…' })).toBeNull();
    unmount();

    serve(bucketKeyEff());
    jobs = [{ id: 'maintenance:9', kind: 'reencrypt', name: 'releases', scope: { bucket: 'releases' }, trigger: 'oneoff', status: 'running', phase: null, percent: 10, progress: { processed: 1, total: 10, bytes: 0, failed: 0, skipped: 0 }, detail: {} }];
    page();
    const button = await screen.findByRole('button', { name: 'Re-Encrypt Bucket…' });
    await waitFor(() => expect(button).toBeDisabled());
    expect(screen.getByRole('heading', { level: 2, name: 'Re-Encryption' })).toBeInTheDocument();
  });

  test('an encryption change opens its dialog on this page, not a link to another interface', async () => {
    serve(bucketKeyEff());
    const user = userEvent.setup();
    page();
    expect(screen.queryByRole('link', { name: /^Change Encryption/ })).toBeNull();
    await user.click(await screen.findByRole('button', { name: 'Change Encryption…' }));
    expect(await screen.findByRole('dialog', { name: 'Change Encryption of releases' })).toBeInTheDocument();
  });

  test.each([
    ['encrypt', bucketKeyEff()],
    ['rotate', bucketKeyEff({ legacy_key_id: 'old' })],
    ['decrypt', eff({ source: 'bucket', reencrypt: true, legacy_key_id: 'old' })],
  ] as const)('both interfaces say the same about stored objects: %s', async (transition, effective) => {
    const { unmount } = renderWithQuery(<ReencryptProposalModal open transition={transition} buckets={['releases']} onClose={() => {}} />);
    await screen.findByRole('button', { name: /Start now/ });
    expect(document.body.textContent).toContain(REENCRYPT_CHANGE[transition]);
    unmount();
    serve(effective);
    const { dialog } = await openDialog();
    expect(dialog.textContent).toContain(REENCRYPT_CHANGE[transition]);
  });

  test('a decrypt keeps the classic warning about the legacy key shim', () => {
    expect(REENCRYPT_CHANGE.decrypt).toMatch(/read only while the legacy key shim is configured/);
  });
});
