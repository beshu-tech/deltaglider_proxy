// Render helpers of the Objects screen (src/next/ObjectsPage) for component tests.
import { vi } from 'vitest';
import type { IamPermission, WhoamiResponse } from '../adminApi';
import { deriveBrowserCapabilities } from '../browserCapabilities';
import NextFrame from '../next/NextFrame';
import ObjectsPage, { type ObjectsPageProps } from '../next/ObjectsPage';
import { useNextUploads } from '../next/useNextUploads';
import { deriveSessionCapabilities } from '../sessionCapabilities';
import type { S3Browser } from '../useS3Browser';
import { renderWithQuery } from './render';

const iam = (rules: Omit<IamPermission, 'id'>[]): WhoamiResponse => ({
  mode: 'iam',
  user: { name: 'dana', access_key_id: 'AK', is_admin: false, permissions: rules.map((r, id) => ({ id, ...r })) },
});
export const READER = iam([{ effect: 'Allow', actions: ['read', 'list'], resources: ['releases/*'] }]);
/** May read and write, but not list: a listing is empty for it, so it proves nothing about a name. */
export const NO_LIST = iam([{ effect: 'Allow', actions: ['read', 'write'], resources: ['releases/*'] }, { effect: 'Deny', actions: ['list'], resources: ['releases/*'] }]);
/** May only write under releases/uploads/: no read, no list, so the server refuses every HEAD. */
export const WRITE_ONLY = iam([{ effect: 'Allow', actions: ['write'], resources: ['releases/uploads/*'] }]);
export const NO_LIST_DELETER = iam([{ effect: 'Allow', actions: ['read', 'write', 'delete'], resources: ['releases/*'] }, { effect: 'Deny', actions: ['list'], resources: ['releases/*'] }]);
/** May write and delete only under releases/docs/. */
export const DOCS_WRITER = iam([{ effect: 'Allow', actions: ['read', 'list', 'write', 'delete'], resources: ['releases/docs/*'] }]);
export const DELETER = iam([{ effect: 'Allow', actions: ['read', 'list', 'write', 'delete'], resources: ['releases/*'] }]);

/** The fields of the browser hook the screen reads, for one object at the bucket root. */
function fakeS3(over: Partial<S3Browser> = {}): S3Browser {
  const browser = {
    objects: [{ key: 'a.txt', size: 3, lastModified: '2026-12-01T10:00:00.000Z' }],
    folders: [],
    allFolders: [],
    prefix: '',
    loading: false,
    isTruncated: false,
    folderMarked: false,
    error: null,
    selectedKeys: new Set(),
    bulkRunning: false,
    bulkProgress: null,
    inspectorObject: null,
    searchQuery: '',
    showHidden: false,
    toggleKey: vi.fn(),
    toggleAll: vi.fn(),
    clearSelection: vi.fn(),
    openInspector: vi.fn(),
    closeInspector: vi.fn(),
    navigate: vi.fn(),
    mutate: vi.fn(),
    removeObject: vi.fn(),
    setSearchQuery: vi.fn(),
    setShowHidden: vi.fn(),
    ...over,
  } as unknown as S3Browser;
  // The hook's rows before the filter: the listed rows, unless a test says otherwise.
  return { ...browser, unfiltered: over.unfiltered ?? { objects: browser.objects, folders: browser.folders } };
}

/** The screen in its frame, as App shows it. */
export function Framed(props: ObjectsPageProps) {
  return (
    <NextFrame uploads={props.uploads} navigate={props.navigate} canAdmin={props.caps.canAdmin} adminSession={props.adminSession} includeOrigins={props.includeBucketOrigins} identity={props.identity}>
      <ObjectsPage {...props} />
    </NextFrame>
  );
}

/** The screen with an upload queue of its own, as App gives it. */
export function WithUploads(props: ObjectsPageProps) {
  return <Framed {...props} uploads={useNextUploads()} />;
}

type ShowOptions = { s3?: Partial<S3Browser>; writesBlocked?: boolean; props?: Partial<ObjectsPageProps>; uploads?: boolean };

/** The props of the Objects screen at bucket `releases` for `identity`; `props` overrides any other prop. */
function objectsProps(identity: WhoamiResponse, { s3 = {}, writesBlocked = false, props = {} }: ShowOptions): ObjectsPageProps {
  const caps = deriveBrowserCapabilities({
    identity,
    session: deriveSessionCapabilities({ valid: true, admin_gui: identity.user?.is_admin === true }),
    bucket: 'releases',
    prefix: s3.prefix ?? '',
    bucketBusy: writesBlocked,
    writablePrefixes: [],
    selectedKeys: [],
    inspectedKey: s3.inspectorObject?.key ?? null,
  });
  return {
    s3: fakeS3(s3),
    caps,
    identity,
    bucket: 'releases',
    search: '?ui=next',
    includeBucketOrigins: true,
    adminSession: false,
    writesBlocked,
    runningJobs: 0,
    navigate: vi.fn(),
    onLogout: vi.fn(),
    onShowShortcuts: vi.fn(),
    onSessionExpired: vi.fn(),
    onSignIn: vi.fn(),
    ...props,
  };
}

/** The Objects screen alone (no frame), for a test that mounts its own frame. */
export function showObjectsElement(identity: WhoamiResponse, opts: ShowOptions = {}) {
  return <ObjectsPage {...objectsProps(identity, opts)} />;
}

/** The Objects screen at bucket `releases` for `identity` in its frame; `props` overrides any other prop. */
export function showObjects(identity: WhoamiResponse, opts: ShowOptions = {}) {
  const Screen = opts.uploads ? WithUploads : Framed;
  return renderWithQuery(<Screen {...objectsProps(identity, opts)} />);
}
