import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { RouterProvider } from 'react-aria-components';
import '../kit/kit.css';
import './next.css';
import { BREAKPOINT } from '../components/shared-styles';
import { useIsNarrow } from '../useIsNarrow';
import { buildBrowserUrl } from '../urlState';
import { toObjectsUrl } from '../objectsUrl';
import { useMainMenu } from './interfaceMenu';
import { settingsLeaf, settingsPath, type SettingsRoute } from '../nextUi';
import { useIamMode } from '../queries/config';
import { DrawerToggle, IconButton } from '../kit/Button';
import { Dialog } from '../kit/Dialog';
import { Drawer } from '../kit/Drawer';
import { useFocusKeeper } from '../kit/focus';
import { MenuButton } from '../kit/Menu';
import { TopBar, ViewSwitcher } from '../kit/Shell';
import { SidebarTree } from '../kit/SidebarTree';
import { BackendDetail, BackendsList } from './BackendsPage';
import { AuditLogList } from './AuditLogPage';
import { DashboardView } from './DashboardPage';
import { EventLogList } from './EventLogPage';
import { DeliveryView } from './DeliveryPage';
import { LogsView } from './LogsPage';
import { TraceView } from './TracePage';
import { JobsList } from './JobsPage';
import { SessionsList } from './SessionsPage';
import { BucketDetail, BucketsList } from './BucketsPage';
import { CredentialsView } from './CredentialsPage';
import { SystemView } from './SystemPage';
import { CompressionView } from './CompressionPage';
import { SetupView } from './SetupPage';
import { AdminBanners } from './AdminBanners';
import { ExternalAuthView } from './ExternalAuthPage';
import { AdmissionView } from './AdmissionPage';
import { LifecycleView, ReplicationView } from './RulesPage';
import { GroupDetail, GroupsList } from './GroupsPage';
import { UserDetail, UsersList, UsersSelectionBar, UsersSelectionTopBar } from './UsersPage';
import { useOpenGoTo } from './frameContext';
import { docHref } from './docsView';
import { classicAdminHref, SETTINGS_HOME, settingsGroups, settingsHref, switcherViews } from './settingsNav';
import { NextProxyDownNotice } from './ProxyDownNotice';

/** The pages whose table gets room to the right: a name or an object key is not cut while the page has free space. */
const TABLE_PAGES: ReadonlySet<string> = new Set(['users', 'groups', 'events']);
/** The pages that show changes kept aside by a sync. */
const IAM_PAGES: ReadonlySet<string> = new Set(['users', 'user', 'groups', 'group', 'externalAuth']);

export interface SettingsPageProps {
  route: SettingsRoute;
  /** The query string (the list filter and sort). */
  search?: string;
  /** The proxy version for About. */
  version?: string;
  /** The app router's navigate (full URLs). */
  navigate: (url: string, opts?: { replace?: boolean }) => void;
  onLogout: () => void;
  onShowShortcuts: () => void;
  onSessionExpired: () => void;
}


/** Only on the Users and Groups pages, so other pages do not load the IAM mode; none while the YAML owns them. */
function NewIamButton({ what, textHidden, onPress }: { what: 'User' | 'Group'; textHidden: boolean; onPress: () => void }) {
  const { readOnly } = useIamMode();
  if (readOnly) return null;
  return what === 'User' ? (
    <IconButton label="New User" icon="add" text="New User…" textHidden={textHidden} onPress={onPress} />
  ) : (
    <IconButton label="New Group" icon="add" text="New Group…" textHidden={textHidden} onPress={onPress} />
  );
}

/** Settings on the new interface: the admin IA as a sidebar, a migrated page in the content; the Dashboard is a view of its own. NextFrame is around it. */
export default function SettingsPage({ route, search = '', version, navigate, onLogout, onShowShortcuts, onSessionExpired }: SettingsPageProps) {
  // The Dashboard is a view of the switcher: no Settings sidebar.
  const board = route.page === 'dashboard';
  const view = board ? 'dashboard' : 'settings';
  const narrow = useIsNarrow(BREAKPOINT.shell);
  const phone = useIsNarrow(BREAKPOINT.phone);
  const [drawerOpen, setDrawerOpen] = useState(false);
  const closeDrawer = useCallback(() => setDrawerOpen(false), []);
  const [about, setAbout] = useState(false);
  const [creatingUser, setCreatingUser] = useState(false);
  const [creatingGroup, setCreatingGroup] = useState(false);
  const [creatingBucket, setCreatingBucket] = useState(false);
  const [selectedUsers, setSelectedUsers] = useState<Set<number>>(() => new Set());
  const selecting = route.page === 'users' && selectedUsers.size > 0;
  const mainRef = useRef<HTMLElement>(null);
  // A removed row (a user, a rule, a group) hands focus to its neighbour.
  useFocusKeeper(mainRef);

  // A new page: the drawer and the dialogs close, and focus goes to the view's heading.
  const place = settingsPath(route);
  const lastPlace = useRef(place);
  useEffect(() => {
    if (lastPlace.current === place) return;
    lastPlace.current = place;
    setDrawerOpen(false);
    setCreatingUser(false);
    setCreatingGroup(false);
    setCreatingBucket(false);
    setSelectedUsers(new Set());
    setAbout(false);
    (mainRef.current?.querySelector<HTMLElement>('h1') ?? mainRef.current)?.focus();
  }, [place]);

  const groups = useMemo(() => settingsGroups(), []);
  const sidebar = <SidebarTree label="Settings sections" groups={groups} current={settingsLeaf(route)} />;
  const views = switcherViews(toObjectsUrl(buildBrowserUrl({})), board ? SETTINGS_HOME : settingsHref(route));
  const openGoTo = useOpenGoTo();
  const mainMenu = useMainMenu({
    toClassic: () => navigate(classicAdminHref(place)),
    onLogout,
    items: [
      { id: 'goto', label: 'Go To…', onAction: openGoTo },
      { id: 'shortcuts', label: 'Keyboard Shortcuts', onAction: onShowShortcuts },
      { id: 'help', label: 'Help', href: docHref() },
      { id: 'about', label: 'About DeltaGlider Proxy', onAction: () => setAbout(true) },
    ],
  });

  return (
    <RouterProvider navigate={(to: string) => navigate(to)}>
      <div className="next-app">
        <a href="#settings-main" className="sr-only sr-only-focusable">{board ? 'Skip to Dashboard' : 'Skip to Settings'}</a>
        {selecting ? (
          <UsersSelectionTopBar search={search} selected={selectedUsers} onSelectedChange={setSelectedUsers} />
        ) : (
          <TopBar
            start={
              <>
                {narrow && !board && <DrawerToggle label="Settings Sections" isOpen={drawerOpen} onPress={() => setDrawerOpen(true)} />}
                {route.page === 'users' && <NewIamButton what="User" textHidden={phone} onPress={() => setCreatingUser(true)} />}
                {route.page === 'groups' && <NewIamButton what="Group" textHidden={phone} onPress={() => setCreatingGroup(true)} />}
                {route.page === 'buckets' && <IconButton label="New Bucket" icon="add" text="New Bucket…" textHidden={phone} onPress={() => setCreatingBucket(true)} />}
              </>
            }
            center={phone ? <span className="kit-topbar__title">{board ? 'Dashboard' : 'Settings'}</span> : <ViewSwitcher views={views} current={view} />}
            end={<MenuButton label="Main Menu" icon="menu" sections={mainMenu} />}
          />
        )}
        <NextProxyDownNotice />
        <AdminBanners onSystem={route.page === 'system'} onIam={IAM_PAGES.has(route.page)} onSessionExpired={onSessionExpired} />
        <div className="next-body">
          {!narrow && !board && <div className="next-side">{sidebar}</div>}
          {narrow && !board && drawerOpen && <Drawer onClose={closeDrawer}>{sidebar}</Drawer>}
          <main id="settings-main" ref={mainRef} tabIndex={-1} className="next-main">
            <div className={board ? 'next-clamp next-clamp--board' : TABLE_PAGES.has(route.page) ? 'next-clamp next-clamp--table' : 'next-clamp'}>
              {route.page === 'backends' && <BackendsList navigate={navigate} onSessionExpired={onSessionExpired} />}
              {route.page === 'backend' && <BackendDetail key={route.name} name={route.name} navigate={navigate} onSessionExpired={onSessionExpired} />}
              {route.page === 'buckets' && (
                <BucketsList search={search} navigate={navigate} onSessionExpired={onSessionExpired} creating={creatingBucket} onCreatingChange={setCreatingBucket} />
              )}
              {route.page === 'bucket' && <BucketDetail key={route.name} name={route.name} navigate={navigate} onSessionExpired={onSessionExpired} />}
              {route.page === 'users' && (
                <UsersList
                  search={search}
                  navigate={navigate}
                  onSessionExpired={onSessionExpired}
                  creating={creatingUser}
                  onCreatingChange={setCreatingUser}
                  selected={selectedUsers}
                  onSelectedChange={setSelectedUsers}
                />
              )}
              {route.page === 'user' && <UserDetail key={route.name} name={route.name} navigate={navigate} onSessionExpired={onSessionExpired} />}
              {route.page === 'groups' && (
                <GroupsList search={search} navigate={navigate} onSessionExpired={onSessionExpired} creating={creatingGroup} onCreatingChange={setCreatingGroup} />
              )}
              {route.page === 'group' && <GroupDetail key={route.name} name={route.name} navigate={navigate} onSessionExpired={onSessionExpired} />}
              {route.page === 'credentials' && <CredentialsView onSessionExpired={onSessionExpired} />}
              {route.page === 'externalAuth' && <ExternalAuthView onSessionExpired={onSessionExpired} />}
              {route.page === 'admission' && <AdmissionView search={search} navigate={navigate} onSessionExpired={onSessionExpired} />}
              {route.page === 'replication' && <ReplicationView key="replication" search={search} navigate={navigate} onSessionExpired={onSessionExpired} />}
              {route.page === 'lifecycle' && <LifecycleView key="lifecycle" search={search} navigate={navigate} onSessionExpired={onSessionExpired} />}
              {route.page === 'sessions' && <SessionsList search={search} navigate={navigate} onSessionExpired={onSessionExpired} />}
              {route.page === 'audit' && <AuditLogList search={search} navigate={navigate} onSessionExpired={onSessionExpired} />}
              {route.page === 'events' && <EventLogList search={search} navigate={navigate} onSessionExpired={onSessionExpired} />}
              {route.page === 'delivery' && <DeliveryView search={search} navigate={navigate} onSessionExpired={onSessionExpired} />}
              {route.page === 'trace' && <TraceView onSessionExpired={onSessionExpired} />}
              {route.page === 'logs' && <LogsView onSessionExpired={onSessionExpired} />}
              {route.page === 'compression' && <CompressionView search={search} navigate={navigate} onSessionExpired={onSessionExpired} />}
              {route.page === 'system' && <SystemView onSessionExpired={onSessionExpired} />}
              {route.page === 'setup' && <SetupView search={search} navigate={navigate} />}
              {route.page === 'jobs' && <JobsList search={search} navigate={navigate} onSessionExpired={onSessionExpired} />}
              {board && <DashboardView version={version} onSessionExpired={onSessionExpired} />}
            </div>
          </main>
        </div>
        {selecting && <UsersSelectionBar selected={selectedUsers} onSelectedChange={setSelectedUsers} onSessionExpired={onSessionExpired} />}
        {phone && !selecting && <ViewSwitcher views={views} current={view} placement="bottom" />}
      </div>
      <Dialog isOpen={about} onCancel={() => setAbout(false)} title="DeltaGlider Proxy">
        <p>{version ? `Version ${version}` : 'Version not known'}</p>
        <p>S3-compatible storage with delta compression</p>
      </Dialog>
    </RouterProvider>
  );
}
