import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { RouterProvider } from 'react-aria-components';
import '../kit/kit.css';
import './next.css';
import { BREAKPOINT } from '../components/shared-styles';
import { useIsNarrow } from '../useIsNarrow';
import { buildBrowserUrl, buildViewUrl } from '../urlState';
import { toObjectsUrl } from '../objectsUrl';
import { classicAdminPath, rememberInterface, settingsLeaf, settingsPath, withoutNextFlag, type SettingsRoute } from '../nextUi';
import { useIamMode } from '../queries/config';
import { IconButton } from '../kit/Button';
import { Dialog } from '../kit/Dialog';
import { Drawer } from '../kit/Drawer';
import type { MenuEntry } from '../kit/logic';
import { MenuButton } from '../kit/Menu';
import { TopBar, ViewSwitcher, type SwitcherView } from '../kit/Shell';
import { SidebarTree } from '../kit/SidebarTree';
import { ToastProvider } from '../kit/Toast';
import { BackendDetail, BackendsList } from './BackendsPage';
import { UserDetail, UsersList } from './UsersPage';
import { settingsGroups, settingsHref } from './settingsNav';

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

/** Settings on the new interface: the admin IA as a sidebar, a migrated page in the content. */
export default function SettingsPage(props: SettingsPageProps) {
  return (
    <ToastProvider>
      <SettingsScreen {...props} />
    </ToastProvider>
  );
}

/** Only on the Users page, so other pages do not load the IAM mode; none while the YAML owns users. */
function NewUserButton({ textHidden, onPress }: { textHidden: boolean; onPress: () => void }) {
  const { readOnly } = useIamMode();
  return readOnly ? null : <IconButton label="New User" icon="add" text="New User…" textHidden={textHidden} onPress={onPress} />;
}

function SettingsScreen({ route, search = '', version, navigate, onLogout, onShowShortcuts, onSessionExpired }: SettingsPageProps) {
  const narrow = useIsNarrow(BREAKPOINT.shell);
  const phone = useIsNarrow(BREAKPOINT.phone);
  const [drawerOpen, setDrawerOpen] = useState(false);
  const closeDrawer = useCallback(() => setDrawerOpen(false), []);
  const [about, setAbout] = useState(false);
  const [creatingUser, setCreatingUser] = useState(false);
  const mainRef = useRef<HTMLElement>(null);

  // A new page: the drawer and the dialogs close, and focus goes to the view's heading.
  const place = settingsPath(route);
  const lastPlace = useRef(place);
  useEffect(() => {
    if (lastPlace.current === place) return;
    lastPlace.current = place;
    setDrawerOpen(false);
    setCreatingUser(false);
    setAbout(false);
    (mainRef.current?.querySelector<HTMLElement>('h1') ?? mainRef.current)?.focus();
  }, [place]);

  const groups = useMemo(() => settingsGroups(), []);
  const sidebar = <SidebarTree label="Settings sections" groups={groups} current={settingsLeaf(route)} />;
  const views: SwitcherView[] = [
    { id: 'objects', label: 'Objects', icon: 'objects', href: toObjectsUrl(buildBrowserUrl({})) },
    { id: 'dashboard', label: 'Dashboard', icon: 'dashboard', href: buildViewUrl('admin', 'dashboard') },
    { id: 'settings', label: 'Settings', icon: 'settings', href: settingsHref(route) },
  ];
  const mainMenu: MenuEntry[][] = [
    [
      { id: 'shortcuts', label: 'Keyboard Shortcuts', onAction: onShowShortcuts },
      { id: 'help', label: 'Help', href: buildViewUrl('docs') },
      {
        id: 'classic',
        label: 'Use Classic Interface',
        onAction: () => {
          rememberInterface('classic');
          navigate(withoutNextFlag(buildViewUrl('admin', classicAdminPath(place))));
        },
      },
      { id: 'about', label: 'About DeltaGlider Proxy', onAction: () => setAbout(true) },
    ],
    [{ id: 'signout', label: 'Sign Out', onAction: onLogout }],
  ];

  return (
    <RouterProvider navigate={(to: string) => navigate(to)}>
      <div className="next-app">
        <a href="#settings-main" className="sr-only sr-only-focusable">Skip to Settings</a>
        <TopBar
          start={
            <>
              {narrow && <IconButton label="Settings Sections" icon="side" onPress={() => setDrawerOpen(true)} />}
              {route.page === 'users' && <NewUserButton textHidden={phone} onPress={() => setCreatingUser(true)} />}
            </>
          }
          center={phone ? <span className="kit-topbar__title">Settings</span> : <ViewSwitcher views={views} current="settings" />}
          end={<MenuButton label="Main Menu" icon="menu" sections={mainMenu} />}
        />
        <div className="next-body">
          {!narrow && <div className="next-side">{sidebar}</div>}
          {narrow && drawerOpen && <Drawer onClose={closeDrawer}>{sidebar}</Drawer>}
          <main id="settings-main" ref={mainRef} tabIndex={-1} className="next-main">
            <div className="next-clamp">
              {route.page === 'backends' && <BackendsList navigate={navigate} onSessionExpired={onSessionExpired} />}
              {route.page === 'backend' && <BackendDetail key={route.name} name={route.name} navigate={navigate} onSessionExpired={onSessionExpired} />}
              {route.page === 'users' && (
                <UsersList
                  search={search}
                  navigate={navigate}
                  onSessionExpired={onSessionExpired}
                  creating={creatingUser}
                  onCreatingChange={setCreatingUser}
                />
              )}
              {route.page === 'user' && <UserDetail key={route.name} name={route.name} navigate={navigate} onSessionExpired={onSessionExpired} />}
            </div>
          </main>
        </div>
        {phone && <ViewSwitcher views={views} current="settings" placement="bottom" />}
      </div>
      <Dialog isOpen={about} onCancel={() => setAbout(false)} title="DeltaGlider Proxy">
        <p>{version ? `Version ${version}` : 'Version not known'}</p>
        <p>S3-compatible storage with delta compression</p>
      </Dialog>
    </RouterProvider>
  );
}
