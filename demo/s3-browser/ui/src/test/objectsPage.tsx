// Render helpers of the Objects screen (src/next/ObjectsPage) for component tests.
import { vi } from 'vitest';
import type { IamPermission, WhoamiResponse } from '../adminApi';
import { deriveBrowserCapabilities } from '../browserCapabilities';
import ObjectsPage, { type ObjectsPageProps } from '../next/ObjectsPage';
import { useNextUploads } from '../next/useNextUploads';
import { deriveSessionCapabilities } from '../sessionCapabilities';
import type { S3Browser } from '../useS3Browser';
import { renderWithQuery } from './render';

export const iam = (rules: Omit<IamPermission, 'id'>[]): WhoamiResponse => ({
  mode: 'iam',
  user: { name: 'dana', access_key_id: 'AK', is_admin: false, permissions: rules.map((r, id) => ({ id, ...r })) },
});
export const READER = iam([{ effect: 'Allow', actions: ['read', 'list'], resources: ['releases/*'] }]);
export const DELETER = iam([{ effect: 'Allow', actions: ['read', 'list', 'write', 'delete'], resources: ['releases/*'] }]);
export const BOOTSTRAP: WhoamiResponse = { mode: 'bootstrap', user: { name: 'admin', access_key_id: 'AK', is_admin: true } };

/** The fields of the browser hook the screen reads, for one object at the bucket root. */
export function fakeS3(over: Partial<S3Browser> = {}): S3Browser {
  return {
    objects: [{ key: 'a.txt', size: 3, lastModified: '2026-12-01T10:00:00.000Z' }],
    folders: [],
    prefix: '',
    loading: false,
    isTruncated: false,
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
}

/** The screen with an upload queue of its own, as App gives it. */
export function WithUploads(props: ObjectsPageProps) {
  return <ObjectsPage {...props} uploads={useNextUploads()} />;
}

/** The Objects screen at bucket `releases` for `identity`; `props` overrides any other prop. */
export function showObjects(identity: WhoamiResponse, { s3 = {}, writesBlocked = false, props = {}, uploads = false }: { s3?: Partial<S3Browser>; writesBlocked?: boolean; props?: Partial<ObjectsPageProps>; uploads?: boolean } = {}) {
  const Screen = uploads ? WithUploads : ObjectsPage;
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
  return renderWithQuery(
    <Screen
      s3={fakeS3(s3)}
      caps={caps}
      identity={identity}
      bucket="releases"
      search="?ui=next"
      includeBucketOrigins
      writesBlocked={writesBlocked}
      runningJobs={0}
      navigate={vi.fn()}
      onLogout={vi.fn()}
      onShowShortcuts={vi.fn()}
      onSessionExpired={vi.fn()}
      onSignIn={vi.fn()}
      {...props}
    />,
  );
}
