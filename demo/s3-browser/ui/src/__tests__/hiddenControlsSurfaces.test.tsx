// R23-2: a table over the classic surfaces that show a name (object, folder, bucket, user, group, metadata): each shows its hidden controls as code points, without the page-wide net.
import { render, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import FilePreview from '../components/FilePreview';
import GroupsPanel from '../components/GroupsPanel';
import InspectorPanel from '../components/InspectorPanel';
import { Modal } from '../components/Modal';
import UsersPanel from '../components/UsersPanel';
import { confirmConflicts } from '../components/confirmConflicts';
import { confirmDeletePlan } from '../components/confirmDelete';
import { bulkDeleteConfirm } from '../bulkDelete';
import { json, mockFetch } from '../test/fetchMock';
import { mockBucketList } from '../test/buckets';
import { EVIL_BASE, EVIL_KEY, leftoverControls } from '../test/hiddenControls';
import { renderWithQuery } from '../test/render';
import { ToastProvider } from '../kit/Toast';
import NewFolderDialog from '../next/NewFolderDialog';
import { PreviewGroup } from '../next/PreviewGroup';
import RenameDialog from '../next/RenameDialog';
import TransferDialog from '../next/TransferDialog';
import { RouterProvider } from 'react-aria-components';
import type { S3Object } from '../types';

vi.mock('../s3client', async (importOriginal) => ({
  ...(await importOriginal<typeof import('../s3client')>()),
  headObject: vi.fn(async () => ({ headers: { 'x-amz-meta-note': 'a \u202Eb\u202C c', 'content-type': 'text/plain' }, storageType: 'passthrough', storedSize: 3 })),
  downloadObject: vi.fn(async () => new Blob(['hello'])),
  getPresignedUrl: vi.fn(async () => 'http://example/presigned'),
  getObjectUrl: () => 'http://example/object',
  deleteObject: vi.fn(),
}));

const SHOWN = 'report ⟨U+202E⟩exe.txt⟨U+202C⟩.txt';
const EVIL_NAME = 'a\u202Eb\u202C';
const MARKED_NAME = 'a⟨U+202E⟩b⟨U+202C⟩';
const OBJ = { key: EVIL_KEY, size: 5, lastModified: '2026-12-01T10:00:00.000Z', etag: '"e"' } as S3Object;

let http: ReturnType<typeof mockFetch>;
beforeEach(() => {
  http = mockFetch();
  mockBucketList(http, ['releases']);
  http.on('GET', '/_/api/admin/config', json({ iam_mode: 'gui', env_overrides: [] }));
  http.on('GET', '/_/api/admin/policies', json([]));
  http.on('GET', '/_/api/admin/users', json([{ id: 4, name: EVIL_NAME, access_key_id: 'AKX', enabled: true, created_at: '2026-12-01 10:00:00', permissions: [], group_ids: [1], version: 'u1' }]));
  http.on('GET', '/_/api/admin/groups', json([{ id: 1, name: EVIL_NAME, description: EVIL_NAME, permissions: [], member_ids: [4], created_at: '', version: 'g1' }]));
});
afterEach(() => vi.unstubAllGlobals());

/** The text of every dialog on the page. */
const dialogs = () => screen.getAllByRole('dialog');

const SURFACES: Array<[string, () => Promise<void>]> = [
  ['classic Details: the header, the path and a metadata value', async () => {
    renderWithQuery(<InspectorPanel canList={false} bucket="releases" object={OBJ} onClose={() => {}} onDeleted={() => {}} hasAdminSession={false} />);
    expect((await screen.findAllByText(SHOWN, { exact: false })).length).toBeGreaterThan(0);
    await screen.findByText('a ⟨U+202E⟩b⟨U+202C⟩ c', { exact: false });
  }],
  ['classic Delete confirm: the question names the stored name', async () => {
    renderWithQuery(<InspectorPanel canList={false} bucket="releases" object={OBJ} onClose={() => {}} onDeleted={() => {}} hasAdminSession={false} />);
    await userEvent.setup().click(await screen.findByRole('button', { name: /Delete object/ }));
    expect(await screen.findByText(`Delete "rtl/${SHOWN}"? This cannot be undone.`)).toBeInTheDocument();
  }],
  ['classic Share dialog: the sentence', async () => {
    renderWithQuery(<InspectorPanel canList={false} bucket="releases" object={OBJ} onClose={() => {}} onDeleted={() => {}} hasAdminSession={false} />);
    await userEvent.setup().click(await screen.findByRole('button', { name: 'Share link' }));
    await screen.findByRole('radio', { name: '7 days' });
    expect(document.body.textContent).toContain(`download “${SHOWN}”`);
  }],
  ['classic Preview: the title', async () => {
    renderWithQuery(<FilePreview open object={OBJ} bucket="releases" onClose={() => {}} />);
    await waitFor(() => expect(document.querySelector('.ant-modal-title')?.textContent).toBe(SHOWN));
  }],
  ['classic bulk Delete plan: the target line', async () => {
    const plan = bulkDeleteConfirm({ objects: 1, folders: 0, files: 1 } as never, { kind: 'Object', name: EVIL_KEY });
    void confirmDeletePlan(plan);
    expect(await screen.findByText(`Object rtl/${SHOWN}`)).toBeInTheDocument();
  }],
  ['classic conflict question: the names in the sentence', async () => {
    void confirmConflicts({ action: 'copy', destBucket: 'releases', total: 1, conflicts: [{ source: 'a', dest: EVIL_KEY }] } as never);
    await screen.findAllByRole('dialog');
    expect(document.body.textContent).toContain(`rtl/${SHOWN}`);
  }],
  ['classic dialog title and static dialog: the Modal of the app', async () => {
    render(<Modal open title={`Delete ${EVIL_NAME}`}>{`body ${MARKED_NAME}`}</Modal>);
    Modal.warning({ title: `Careful ${EVIL_NAME}`, content: `Content ${EVIL_NAME}` });
    expect(await screen.findByText(`Delete ${MARKED_NAME}`)).toBeInTheDocument();
    expect((await screen.findAllByText(`Careful ${MARKED_NAME}`)).length).toBeGreaterThan(0);
    expect(await screen.findByText(`Content ${MARKED_NAME}`)).toBeInTheDocument();
  }],
  ['classic Users: the list and the edit form title', async () => {
    renderWithQuery(<UsersPanel />);
    await userEvent.setup().click((await screen.findAllByText(MARKED_NAME, { exact: false }))[0]);
    expect(await screen.findByText(`Edit: ${MARKED_NAME}`)).toBeInTheDocument();
  }],
  ['classic Groups: the list and the edit form', async () => {
    renderWithQuery(<GroupsPanel />);
    await userEvent.setup().click((await screen.findAllByText(MARKED_NAME, { exact: false }))[0]);
    await screen.findAllByText(MARKED_NAME, { exact: false });
  }],
  ['next Rename: the dialog names the stored name', async () => {
    renderWithQuery(<RouterProvider navigate={vi.fn()}><ToastProvider><RenameDialog bucket="releases" objectKey={EVIL_KEY} canList={() => true} canRead={() => true} onClose={vi.fn()} onRenamed={vi.fn()} onFailure={() => false} /></ToastProvider></RouterProvider>);
    await screen.findByRole('dialog');
    expect(document.body.textContent).toContain(SHOWN);
  }],
  ['next New Folder: the folder it goes into', async () => {
    renderWithQuery(<RouterProvider navigate={vi.fn()}><ToastProvider><NewFolderDialog bucket="releases" prefix={`dir${EVIL_NAME}/`} folders={[]} onClose={vi.fn()} onCreated={vi.fn()} onFailure={() => false} /></ToastProvider></RouterProvider>);
    await screen.findByRole('dialog');
    expect(document.body.textContent).toContain(`dir${MARKED_NAME}/`);
  }],
  ['next Copy To: the source folder in the sentence', async () => {
    renderWithQuery(
      <RouterProvider navigate={vi.fn()}><ToastProvider>
        <TransferDialog action="copy" selection={{ objects: 1, folders: 0 }} selectionKeys={[]} buckets={['releases']} bucket="releases" prefix={`dir${EVIL_NAME}/`} onCancel={vi.fn()} onStop={vi.fn()} onConfirm={async () => null} />
      </ToastProvider></RouterProvider>,
    );
    await screen.findByRole('dialog');
  }],
  ['next Preview: the label of the text', async () => {
    renderWithQuery(<PreviewGroup bucket="releases" object={{ ...OBJ, key: `rtl/${EVIL_BASE}` }} />);
    await userEvent.setup().click(await screen.findByRole('button', { name: /Show Preview/i }));
    expect(await screen.findByRole('region', { name: `Contents of ${SHOWN}` })).toBeInTheDocument();
  }],
];

test.each(SURFACES)('%s', async (_name, open) => {
  await open();
  void dialogs;
  void within;
  expect(leftoverControls()).toEqual([]);
});
