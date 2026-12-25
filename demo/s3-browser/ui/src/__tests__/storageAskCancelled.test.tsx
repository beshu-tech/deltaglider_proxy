// A user who closes the storage tick dialog cancels the change: no error text shows, in either interface, for every write that asks.
import { screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import type { ReactElement } from 'react';
import { RouterProvider } from 'react-aria-components';
import { act, renderHook } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, test, vi } from 'vitest';
import { useBackupImportExport } from '../hooks/useBackupImportExport';
import { message } from '../toast';
import BackendsPanel from '../components/BackendsPanel';
import { StorageConfirmHost } from '../components/StorageConfirmHost';
import CreateBucketModal from '../components/CreateBucketModal';
import { ConfirmableRefusal } from '../errorHandling';
import { StorageAskCancelled, withStorageConfirm } from '../confirmBroker';
import { ToastProvider } from '../kit/Toast';
import { AddBackendDialog } from '../next/BackendDialogs';
import { BackendDetail } from '../next/BackendsPage';
import { NewBucketDialog } from '../next/BucketDialogs';
import { NextStorageConfirmHost } from '../next/StorageConfirmHost';
import type { StorageChange } from '../storageChange';
import { json, mockFetch } from '../test/fetchMock';
import { renderWithQuery } from '../test/render';

vi.mock('../s3client', async (importOriginal) => ({ ...(await importOriginal<typeof import('../s3client')>()), createBucket: vi.fn() }));
import { createBucket } from '../s3client';

const SENTENCE = /is removed|now maps to/;
const ROW: StorageChange = { class: 'backend', subject: "backend 'aws-dr'", token: 'backend:aws-dr', covers: [], before: 'filesystem /d', after: 'is removed', confirmed: false };
const REFUSAL = { storage_changes: [ROW], storage_confirm_all: 'all@d1' };
const refused = () => json({ error: 'refused', ...REFUSAL }, 409);

const NONE = { mode: 'none', has_key: false, shim_active: false };
const fs = (name: string) => ({ name, backend_type: 'filesystem', path: `/data/${name}`, endpoint: null, region: null, force_path_style: null, has_credentials: false, encryption: NONE, health: { status: 'healthy', detail: null, probed_at: 1_700_000_000 } });
const BACKENDS = { backends: [fs('main'), fs('aws-dr')], default_backend: 'main' };

let http: ReturnType<typeof mockFetch>;
let errorToast: ReturnType<typeof vi.spyOn>;
beforeEach(() => {
  http = mockFetch();
  errorToast = vi.spyOn(message, 'error').mockImplementation(() => undefined as never);
  http.on('GET', '/_/api/admin/backends', json(BACKENDS));
  http.on('GET', '/_/api/admin/buckets', json({ buckets: [] }));
  http.on('GET', '/_/api/admin/config', json({ env_overrides: [], max_delta_ratio: 0.75 }));
  http.on('GET', '/_/api/admin/config/section/advanced', json({}));
  http.on('GET', '/_/api/admin/config/section/storage', json({ backends: [{ name: 'main', type: 'filesystem' }, { name: 'aws-dr', type: 'filesystem' }] }));
  http.on('GET', '/_/api/admin/jobs', json({ jobs: [] }));
});
// R26-1: a cancel is the user's choice; in no member of the class does it raise an error toast.
afterEach(() => {
  expect(errorToast).not.toHaveBeenCalled();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

const noRefusalText = () => expect(screen.queryByText(SENTENCE)).toBeNull();

describe('the choke point', () => {
  test('a cancelled ask throws StorageAskCancelled, which is still the refusal', async () => {
    renderWithQuery(<StorageConfirmHost />);
    const done = withStorageConfirm(async () => {
      throw new ConfirmableRefusal('refused', 409, REFUSAL);
    });
    const caught = done.catch((e: unknown) => e);
    await userEvent.setup().click(await screen.findByRole('button', { name: 'Cancel' }));
    const e = await caught;
    expect(e).toBeInstanceOf(StorageAskCancelled);
    expect(e).toBeInstanceOf(ConfirmableRefusal);
  });
});

describe('next', () => {
  const navigate = vi.fn();
  const page = (ui: ReactElement) =>
    renderWithQuery(
      <RouterProvider navigate={navigate}>
        <ToastProvider>
          {ui}
          <NextStorageConfirmHost />
        </ToastProvider>
      </RouterProvider>,
    );

  test('Remove Backend: closing the tick dialog closes the confirm, with no error text', async () => {
    http.on('DELETE', '/_/api/admin/backends/aws-dr', refused());
    const user = userEvent.setup();
    page(<BackendDetail name="aws-dr" navigate={navigate} onSessionExpired={vi.fn()} />);
    await user.click(await screen.findByRole('button', { name: 'Remove Backend…' }));
    await user.click(within(await screen.findByRole('alertdialog')).getByRole('button', { name: 'Remove Backend' }));
    const tick = await screen.findByRole('alertdialog', { name: 'Apply the Change?' });
    await user.click(within(tick).getByRole('button', { name: 'Cancel' }));
    await waitFor(() => expect(screen.queryByRole('alertdialog')).toBeNull());
    noRefusalText();
    expect(http.callsTo('DELETE', '/_/api/admin/backends/aws-dr')).toHaveLength(1);
  });

  test('Add Backend: closing the tick dialog leaves the form with no error text', async () => {
    http.on('POST', '/_/api/admin/backends', refused());
    const user = userEvent.setup();
    page(<AddBackendDialog existing={['main']} currentDefault={undefined} onCancel={vi.fn()} onAdded={vi.fn()} onSessionExpired={vi.fn()} />);
    await user.type(await screen.findByRole('textbox', { name: 'Name' }), 'cold');
    await user.type(screen.getByRole('textbox', { name: 'Data Directory' }), '/data/cold');
    await user.click(screen.getByRole('button', { name: 'Add Backend' }));
    const tick = await screen.findByRole('alertdialog', { name: 'Apply the Change?' });
    await user.click(within(tick).getByRole('button', { name: 'Cancel' }));
    await waitFor(() => expect(screen.queryByRole('alertdialog', { name: 'Apply the Change?' })).toBeNull());
    noRefusalText();
    expect(screen.queryByRole('alert')).toBeNull();
    expect(screen.getByRole('button', { name: 'Add Backend' })).toBeEnabled();
  });

  test('New Bucket: closing the tick dialog leaves the form with no error text', async () => {
    http.on('GET', /encryption-preview/, json({ mode: 'none', encrypts: false }));
    const create = vi.fn().mockRejectedValue(new StorageAskCancelled(new ConfirmableRefusal('refused', 409, REFUSAL)));
    const user = userEvent.setup();
    page(<NewBucketDialog existing={[]} backends={BACKENDS.backends as never} defaultBackend="main" create={create} onClose={vi.fn()} onSessionExpired={vi.fn()} />);
    await user.type(await screen.findByRole('textbox', { name: 'Name' }), 'media');
    await user.click(screen.getByRole('button', { name: 'Create Bucket' }));
    await waitFor(() => expect(create).toHaveBeenCalled());
    await waitFor(() => expect(screen.getByRole('button', { name: 'Create Bucket' })).toBeEnabled());
    noRefusalText();
    expect(screen.queryByRole('alert')).toBeNull();
  });
});

describe('classic', () => {
  test('Remove backend: closing the tick dialog leaves no confirm and no error text', async () => {
    http.on('DELETE', '/_/api/admin/backends/aws-dr', refused());
    const user = userEvent.setup();
    renderWithQuery(
      <>
        <BackendsPanel />
        <StorageConfirmHost />
      </>,
    );
    await user.click(await screen.findByRole('button', { name: 'More actions for backend aws-dr' }));
    await user.click(await screen.findByText('Remove backend…'));
    await user.click(await screen.findByRole('button', { name: /^Remove backend$/ }));
    const tick = (await screen.findByText('Stored Objects Not Served')).closest<HTMLElement>('[role="dialog"]')!;
    await user.click(within(tick).getByRole('button', { name: 'Cancel' }));
    await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
    noRefusalText();
    expect(screen.queryByText(/did not remove the backend/)).toBeNull();
  });

  test('Create backend: closing the tick dialog leaves the form with no error text', async () => {
    http.on('POST', '/_/api/admin/backends', refused());
    const user = userEvent.setup();
    renderWithQuery(
      <>
        <BackendsPanel />
        <StorageConfirmHost />
      </>,
    );
    await user.click(await screen.findByTestId('backends-add'));
    await user.type(screen.getByTestId('backend-name'), 'cold');
    await user.type(screen.getByTestId('backend-path'), '/data/cold');
    await user.click(screen.getByTestId('backend-create'));
    const tick = (await screen.findByText('Stored Objects Not Served')).closest<HTMLElement>('[role="dialog"]')!;
    await user.click(within(tick).getByRole('button', { name: 'Cancel' }));
    await waitFor(() => expect(screen.queryByText('Stored Objects Not Served')).toBeNull());
    noRefusalText();
    expect(screen.queryByText(/did not create the backend/)).toBeNull();
  });

  test('Create bucket: a cancelled ask leaves the dialog with no error text', async () => {
    vi.mocked(createBucket).mockReset().mockRejectedValue(new StorageAskCancelled(new ConfirmableRefusal('refused', 409, REFUSAL)));
    const user = userEvent.setup();
    renderWithQuery(<CreateBucketModal open canAdmin={false} onClose={() => {}} onCreated={() => {}} />);
    await user.type(await screen.findByLabelText('Bucket name'), 'media');
    await user.click(screen.getByRole('button', { name: 'Create' }));
    await waitFor(() => expect(createBucket).toHaveBeenCalled());
    await waitFor(() => expect(screen.getByRole('button', { name: 'Create' })).toBeEnabled());
    expect(screen.queryByRole('alert')).toBeNull();
    expect(screen.queryByText(/was not created/)).toBeNull();
  });
});

describe('classic, the members that wrote their own cancel text', () => {
  const zip = new File(['zip'], 'dgp-backup.zip', { type: 'application/zip' });
  const DOWN = { subject: 'releases', token: 'releases', kind: 'bucket', name: 'releases', before: "aes256-gcm-proxy (key id 'k1')" };
  test.each([
    ['Restore backup, storage rows', json({ error: 'refused', stage: 'apply_config_yaml', ...REFUSAL }, 422), 'Nothing was restored. The backup changes where stored objects are served, and the change was not confirmed.'],
    ['Restore backup, an encryption downgrade', json({ error: 'refused', stage: 'apply_config_yaml', encryption_downgrades: [DOWN] }, 422), 'Nothing was restored. The backup turns encryption off for new objects, and the change was not confirmed.'],
  ])('%s: a neutral notice, no error toast', async (_name, refusal, sentence) => {
    http.on('POST', '/_/api/admin/backup', refusal);
    const info = vi.spyOn(message, 'info').mockImplementation(() => undefined as never);
    renderWithQuery(<StorageConfirmHost />);
    const { result } = renderHook(() => useBackupImportExport());
    let done!: Promise<void>;
    act(() => {
      done = result.current.runBackupImport(zip, 'full', 'replace');
    });
    const dialog = await screen.findByRole('dialog');
    await userEvent.setup().click(within(dialog).getByRole('button', { name: 'Cancel' }));
    await act(() => done);
    expect(info).toHaveBeenCalledWith(sentence, 8);
  });
});
