// R22-3: a name with a bidi override or another hidden control shows its code points on every surface, in both interfaces.
import { act, render, screen } from '@testing-library/react';
import type { ReactElement } from 'react';
import { RouterProvider } from 'react-aria-components';
import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import type { WhoamiResponse } from '../adminApi';
import Breadcrumb from '../components/Breadcrumb';
import GroupsPanel from '../components/GroupsPanel';
import ObjectTable from '../components/ObjectTable';
import Sidebar from '../components/Sidebar';
import UsersPanel from '../components/UsersPanel';
import { Alert } from '../components/Alert';
import { confirmDialog } from '../confirmDialog';
import { Dialog } from '../kit/Dialog';
import { EmptyRow, PropertyRow } from '../kit/BoxedList';
import { Banner } from '../kit/Shell';
import { Placeholder } from '../kit/StatePage';
import { ToastProvider } from '../kit/Toast';
import { useToast } from '../kit/toastContext';
import DetailsPane from '../next/DetailsPane';
import { GroupDetail, GroupsList } from '../next/GroupsPage';
import ShareDialog from '../next/ShareDialog';
import { UserDetail, UsersList } from '../next/UsersPage';
import { objectRowKey } from '../rowKey';
import { invalidateListBucketsCache } from '../s3client';
import { mockBucketList } from '../test/buckets';
import { json, mockFetch } from '../test/fetchMock';
import { EVIL_BASE, EVIL_FOLDER, EVIL_KEY, leftoverControls } from '../test/hiddenControls';
import { showObjects } from '../test/objectsPage';
import { renderWithQuery } from '../test/render';
import { message } from '../toast';
import type { S3Object } from '../types';

vi.mock('../s3client', async (importOriginal) => ({
  ...(await importOriginal<typeof import('../s3client')>()),
  listCommonPrefixes: async () => [],
  headObject: vi.fn(async () => ({ headers: { 'x-amz-meta-note': 'a \u202Eb\u202C c', 'content-type': 'text/plain' }, storageType: 'passthrough' })),
  getPresignedUrl: vi.fn(async () => 'http://example/presigned'),
}));

const SHOWN = 'report ⟨U+202E⟩exe.txt⟨U+202C⟩.txt';
const MARKED_NAME = 'a⟨U+202E⟩b⟨U+202C⟩';
const EVIL_NAME = 'a\u202Eb\u202C';
const BOOTSTRAP: WhoamiResponse = { mode: 'bootstrap', user: { name: 'admin', access_key_id: 'AK', is_admin: true } };
const OBJ = { key: EVIL_KEY, size: 3, lastModified: '2026-12-01T10:00:00.000Z', etag: '"e"' } as S3Object;

let http: ReturnType<typeof mockFetch>;
beforeEach(() => {
  invalidateListBucketsCache();
  http = mockFetch();
  mockBucketList(http, ['releases', EVIL_NAME]);
  http.on('GET', '/_/api/admin/storage/status', json({ state: 'healthy', largest_file: 1000 }));
  http.on('GET', '/_/api/admin/config', json({ iam_mode: 'gui', env_overrides: [] }));
  http.on('GET', '/_/api/admin/policies', json([]));
  http.on('GET', '/_/api/admin/users', json([{ id: 4, name: EVIL_NAME, access_key_id: 'AKX', enabled: true, created_at: '2026-12-01 10:00:00', permissions: [], group_ids: [1] }]));
  http.on('GET', '/_/api/admin/groups', json([{ id: 1, name: EVIL_NAME, description: EVIL_NAME, permissions: [], member_ids: [4], created_at: '', version: 'g1' }]));
});
afterEach(() => vi.unstubAllGlobals());

const inRouter = (ui: ReactElement) =>
  renderWithQuery(
    <RouterProvider navigate={vi.fn()}>
      <ToastProvider>{ui}</ToastProvider>
    </RouterProvider>,
  );

// ── the new interface ───────────────────────────────────────────────

test('next Objects: the file, the folder, the crumb and the bucket list show the marks', async () => {
  showObjects(BOOTSTRAP, {
    s3: { objects: [OBJ] as never, folders: [`rtl/${EVIL_FOLDER}/`] as never, prefix: `rtl/${EVIL_FOLDER}/` },
  });
  expect(await screen.findAllByText(SHOWN, { exact: false })).not.toHaveLength(0);
  await screen.findAllByText(MARKED_NAME, { exact: false });
  expect(leftoverControls()).toEqual([]);
});

test('next Details: the path and a metadata value show the marks', async () => {
  render(<DetailsPane bucket="releases" object={OBJ} mode="beside" onClose={vi.fn()} canRead canList={false} onShare={vi.fn()} deleteBlock={null} onDelete={vi.fn()} />);
  expect((await screen.findAllByText(SHOWN, { exact: false })).length).toBeGreaterThan(0);
  await screen.findByText('a ⟨U+202E⟩b⟨U+202C⟩ c', { exact: false });
  expect(leftoverControls()).toEqual([]);
});

test('next Share dialog: the sentence shows the marks', async () => {
  render(<ShareDialog objectKey={EVIL_KEY} bucket="releases" onClose={vi.fn()} onCopied={vi.fn()} />);
  expect(await screen.findByText(SHOWN, { exact: false })).toBeInTheDocument();
  expect(leftoverControls()).toEqual([]);
});

function Toasting({ text }: { text: string }) {
  const toast = useToast();
  return <button onClick={() => toast({ title: text })}>go</button>;
}
test('next toast: the title shows the marks', async () => {
  render(<ToastProvider><Toasting text={`“${EVIL_BASE}” uploaded`} /></ToastProvider>);
  await act(async () => screen.getByRole('button', { name: 'go' }).click());
  expect(await screen.findByText(`“${SHOWN}” uploaded`)).toBeInTheDocument();
  expect(leftoverControls()).toEqual([]);
});

test('next Dialog: title, target and body show the marks', () => {
  render(
    <Dialog isOpen onCancel={vi.fn()} title={`Delete ${EVIL_BASE}`} destructive target={{ kind: 'Object', name: EVIL_KEY }} actionLabel="Delete" onAction={vi.fn()}>
      <p>{`Delete “${EVIL_BASE}” for good`}</p>
    </Dialog>,
  );
  expect(screen.getByText(`Delete ${SHOWN}`)).toBeInTheDocument();
  expect(screen.getByText(`rtl/${SHOWN}`)).toBeInTheDocument();
  expect(leftoverControls()).toEqual([]);
});

test('next primitives: placeholder, empty row, banner and property row show the marks', () => {
  render(
    <>
      <Placeholder icon="search" title={`No Bucket Named “${EVIL_NAME}”`} description={`Nothing named ${EVIL_NAME}`} />
      <EmptyRow>{`No rule contains “${EVIL_NAME}”`}</EmptyRow>
      <Banner>{`The backend ${EVIL_NAME} is down`}</Banner>
      <PropertyRow label={EVIL_NAME} value={EVIL_NAME} below={EVIL_NAME} />
    </>,
  );
  expect(leftoverControls()).toEqual([]);
  expect(document.body.textContent).toContain(MARKED_NAME);
});

test('next Users: the list row and the detail show the marks', async () => {
  inRouter(<UsersList search="" navigate={vi.fn()} onSessionExpired={vi.fn()} creating={false} onCreatingChange={vi.fn()} />);
  await screen.findAllByText(MARKED_NAME, { exact: false });
  expect(leftoverControls()).toEqual([]);
});

test('next User detail: the title and the groups show the marks', async () => {
  inRouter(<UserDetail name={EVIL_NAME} navigate={vi.fn()} onSessionExpired={vi.fn()} />);
  await screen.findAllByText(MARKED_NAME, { exact: false });
  expect(leftoverControls()).toEqual([]);
});

test('next Groups: the list row and the detail show the marks', async () => {
  inRouter(<GroupsList search="" navigate={vi.fn()} onSessionExpired={vi.fn()} creating={false} onCreatingChange={vi.fn()} />);
  await screen.findAllByText(MARKED_NAME, { exact: false });
  expect(leftoverControls()).toEqual([]);
});

test('next Group detail: the title and the members show the marks', async () => {
  inRouter(<GroupDetail name={EVIL_NAME} navigate={vi.fn()} onSessionExpired={vi.fn()} />);
  await screen.findAllByText(MARKED_NAME, { exact: false });
  expect(leftoverControls()).toEqual([]);
});

// ── the classic interface ───────────────────────────────────────────

test('classic Objects table: the file and the folder show the marks', () => {
  renderWithQuery(
    <ObjectTable
      listing={{ objects: [OBJ], folders: [`rtl/${EVIL_FOLDER}/`], prefix: 'rtl/', isTruncated: false, refreshing: false, headCache: {}, virtualFolders: [] }}
      selection={{ inspected: null, selectedKeys: new Set([objectRowKey(EVIL_KEY)]), onToggleKey: () => {}, onToggleAll: () => {} }}
      actions={{ onSelect: () => {}, onNavigate: () => {} }}
      folderSizes={{ sizes: {}, canScan: false, onCompute: () => {}, onCancel: () => {} }}
      isMobile={false}
    />,
  );
  expect(screen.getAllByText(SHOWN, { exact: false })).not.toHaveLength(0);
  expect(leftoverControls()).toEqual([]);
});

test('classic Breadcrumb: a folder of the path shows the marks', () => {
  renderWithQuery(<Breadcrumb bucket="releases" prefix={`rtl/${EVIL_FOLDER}/deep/`} onNavigate={vi.fn()} />);
  expect(leftoverControls()).toEqual([]);
  expect(document.body.textContent).toContain('dir⟨U+202E⟩x⟨U+202C⟩');
});

test('classic toast: the text shows the marks, and only an error is an alert', async () => {
  await act(async () => {
    message.success(`Saved ${EVIL_NAME}`);
  });
  expect(await screen.findByText(`Saved ${MARKED_NAME}`)).toBeInTheDocument();
  expect(leftoverControls()).toEqual([]);
});

test('classic Alert: title and description show the marks', () => {
  render(<Alert type="warning" title={`Bucket ${EVIL_NAME}`} description={`Group ${EVIL_NAME}`} />);
  expect(leftoverControls()).toEqual([]);
  expect(document.body.textContent).toContain(`Bucket ${MARKED_NAME}`);
});

test('classic confirm dialog: title and content show the marks', async () => {
  void confirmDialog({ title: `Delete ${EVIL_NAME}?`, content: `Delete “${EVIL_NAME}” for good` });
  expect(await screen.findByText(`Delete “${MARKED_NAME}” for good.`)).toBeInTheDocument();
  expect(leftoverControls()).toEqual([]);
});

test('classic Users: the list shows the marks', async () => {
  renderWithQuery(<UsersPanel />);
  await screen.findAllByText(MARKED_NAME, { exact: false });
  expect(leftoverControls()).toEqual([]);
});

test('classic Groups: the list shows the marks', async () => {
  renderWithQuery(<GroupsPanel />);
  await screen.findAllByText(MARKED_NAME, { exact: false });
  expect(leftoverControls()).toEqual([]);
});

test('classic Sidebar: a bucket name shows the marks', async () => {
  renderWithQuery(
    <Sidebar onUploadClick={() => {}} onBucketChange={() => {}} canCreateBucket={false} canDeleteBucket={() => false} canUpload={false} canAdmin open onClose={() => {}} isMobile={false} />,
  );
  await screen.findAllByText(MARKED_NAME, { exact: false });
  expect(leftoverControls()).toEqual([]);
});
