import { useState, useEffect, useLayoutEffect, useRef, useCallback, useMemo, type ReactNode } from 'react';
import { Layout, Spin, Grid } from 'antd';
import { message } from './toast';
import useS3Browser from './useS3Browser';
import TopBar from './components/TopBar';
import { useBucketMaintenance } from './queries/maintenance';
import { useQueryClient } from '@tanstack/react-query';
import { useSignedInKey, WHOAMI_KEY } from './queries/config';
import { bucketWritesBlocked } from './maintenanceStatus';
import Sidebar from './components/Sidebar';
import InspectorPanel from './components/InspectorPanel';
import ReloginModal from './components/ReloginModal';
import StorageBanner from './components/StorageBanner';
import { adminTarget, carryQuery, SETTINGS_HOME, titleCase } from './next/settingsNav';
import { docHref } from './next/docsView';
import FilePreview from './components/FilePreview';
import DropZone from './components/DropZone';
import ConnectPage from './components/ConnectPage';
import type { ConnectOutcome } from './hooks/useConnect';
import { useBucketAvailability } from './hooks/useBucketAvailability';
import { useBackendRecoveryWatch } from './backendRecovery';
import { forgetsRememberedBucket, forgetUnseenRememberedBucket } from './bucketAvailability';
import FileBrowserSessionTip from './components/FileBrowserSessionTip';
import AccountMenu from './components/AccountMenu';
import ShortcutsHelp from './components/ShortcutsHelp';
import { NextStorageConfirmHost } from './next/StorageConfirmHost';
import { StorageConfirmHost } from './components/StorageConfirmHost';
import { ProxyDownNotice } from './components/ProxyDownNotice';
import { AdminScreen, DocsScreen, PaletteScreen, NextDocsScreen, NextFrameScreen, NextGateLoading, NextRelogin, NextSignIn, ObjectsScreen, SettingsScreen, ShortcutsDialog } from './screens/LazyScreens';
import UploadScreen from './screens/UploadScreen';
import BrowserScreen from './screens/BrowserScreen';
import MissingBucketScreen from './screens/MissingBucketScreen';
import { useGlobalShortcuts } from './useGlobalShortcuts';
import { useBrowserKeyboardNav } from './useBrowserKeyboardNav';
import { useFocusMainOnPlaceChange } from './focusOnNavigate';
import { useFilePreview } from './browser/useFilePreview';
import { getBucket, setBucket, hasCredentials, disconnect, initFromSession, getCredentials } from './s3client';
import { focusPageTitle } from './kit/focus';
import { clearSessionCredentials } from './sessionApi';
import { needsSignIn } from './sessionGate';
import { adminLogout, whoami, checkSession, hasLiveSession, resolveIamIdentity } from './adminApi';
import type { WhoamiResponse } from './adminApi';
import { deriveSessionCapabilities, hasSessionToEnd, showsFilesOnlyTip, showsSettingsEntry } from './sessionCapabilities';
import { deriveBrowserCapabilities, uploadEntryOffered } from './browserCapabilities';
import { useColors } from './ThemeContext';
import useComputeSize from './useComputeSize';
import { NavigationContext } from './NavigationContext';
import { canRequestPrefixUsageScan, canSeeBucket, canUse, knowsNoAccess, writablePrefixesForBucket } from './permissions';
import { askBeforeDroppingEdits, hasEditsToDrop, useUrlRouter } from './useUrlRouter';
import { registerAccountLostHandler, requestRelogin } from './sessionRelogin';
import { onAdminSignIn } from './sessionSignal';
import { sessionEndKind } from './sessionEnd';
import { ADMIN_FAILURE } from './adminFailure';
import { buildViewUrl, buildBrowserUrl, type View } from './urlState';
import { parseSort, toObjectsUrl } from './objectsUrl';
import { arriveOnMigratedScreen, isNextSearch, settingsItemName, withNextFlag } from './nextUi';
import { switchToNextInterface } from './nextSwitch';
import { writeStorage } from './safeStorage';
import { adminTabLabel, pageHeading, pageTitle, useOpenDocTitle, usePageSubject } from './pageTitle';
import { headerForPath } from './components/adminNavigation';
import { identitySummary } from './identitySummary';
import { useNextUploads } from './next/useNextUploads';

const { useBreakpoint } = Grid;

const SESSION_EXPIRED_TEXT = 'Your session expired. Sign in again to continue.';

/** Full-screen views hide the main sidebar and TopBar */
const FULLSCREEN_VIEWS: Set<View> = new Set(['admin', 'docs']);

export default function App() {
  const colors = useColors();

  const { view, subPath, browser, navigate, search } = useUrlRouter();
  // Stable "go back to browser" callback: a fresh arrow per render would
  // propagate to every admin panel and re-render them all.
  // The opt-in interface (src/next/): a screen's URL plus ?ui=next.
  const nextFlag = isNextSearch(search);
  const navigateToBrowse = useCallback(
    () => navigate(nextFlag ? toObjectsUrl(buildViewUrl('browser')) : buildViewUrl('browser')),
    [navigate, nextFlag],
  );
  // An upload address on the new interface is the Objects screen: it uploads there.
  const objectsView = (view === 'browser' || view === 'upload') && nextFlag;
  const target = useMemo(() => (view === 'admin' ? adminTarget(subPath) : null), [view, subPath]);
  // The browser hooks build classic URLs: on the Objects screen they keep its flag and sort.
  const browserNavigate = useCallback(
    (url: string, opts?: { replace?: boolean }) =>
      isNextSearch(window.location.search)
        ? navigate(toObjectsUrl(url, parseSort(window.location.search)), opts)
        : navigate(url, opts),
    [navigate],
  );
  const [siderOpen, setSiderOpen] = useState(false);
  const [needsConnect, setNeedsConnect] = useState(true); // start true, resolved in useEffect
  const [sessionLoading, setSessionLoading] = useState(true);
  const [firstLoadDone, setFirstLoadDone] = useState(false);
  const [identity, setIdentity] = useState<WhoamiResponse | null>(null);
  const [bucketCount, setBucketCount] = useState<number | null>(null);
  // The pages read who is signed in from the cache, with no request of their own (`useSignedInKey`).
  const queries = useQueryClient();
  // An observer, so the cached answer is not collected while no page reads it.
  useSignedInKey();
  useEffect(() => {
    if (identity) queries.setQueryData(WHOAMI_KEY, identity);
    else queries.removeQueries({ queryKey: WHOAMI_KEY, exact: true });
  }, [identity, queries]);
  // The bucket list failed because the keys do not sign in.
  const [bucketsNeedSignIn, setBucketsNeedSignIn] = useState(false);
  // The sidebar's bucket names (null until listed): a linked bucket that is
  // not among them shows "No bucket named …" at its own URL.
  const [bucketNames, setBucketNames] = useState<string[] | null>(null);
  const [flaggedBuckets, setFlaggedBuckets] = useState<string[]>([]);
  // Stable: the Sidebar reloads its list whenever this callback changes.
  const urlBucketRef = useRef('');
  const handleBucketNames = useCallback((names: string[], flagged: string[]) => {
    // A remembered bucket that the list lacks (a missing one that an old link opened) is forgotten when the URL names none.
    if (forgetsRememberedBucket(urlBucketRef.current, names, getBucket())) setBucket('');
    setBucketNames(names);
    setFlaggedBuckets(flagged);
  }, []);
  const [createBucketFocusSignal, setCreateBucketFocusSignal] = useState(0);
  // Files dropped onto the browser (from Finder) are staged here and the Upload
  // view is opened so the user can confirm/adjust the destination prefix before
  // they commit. Consumed once by UploadPage on mount, then cleared.
  const [droppedFiles, setDroppedFiles] = useState<File[]>([]);
  // Destination prefix captured at the moment the Upload view was opened (drop
  // or sidebar button). Needed because navigating to /_/upload wipes
  // browser.prefix from the URL, so uploadPrefix recomputes to '' — without
  // this capture the upload view would always open at bucket root. A stale
  // value across history back/forward into /_/upload is fine: it restores the
  // previous upload session's target, and the destination is editable anyway.
  const [uploadSeedPrefix, setUploadSeedPrefix] = useState<string | null>(null);
  // App-wide keyboard-shortcuts help modal (opened by `?`, the header help
  // icon, and the admin command palette). Owned here so a single instance
  // serves every view.
  const [shortcutsOpen, setShortcutsOpen] = useState(false);
  // The new interface's uploads live here: a switch to Settings and back keeps them.
  const nextUploads = useNextUploads();
  // Said on the new interface's screens: why the sign-in screen is back, and what a sign-in could not save.
  const [signInNotice, setSignInNotice] = useState<string | null>(null);
  const [toastNotice, setToastNotice] = useState<{ id: number; title: string } | null>(null);
  const showShortcuts = useCallback(() => setShortcutsOpen(true), []);
  const [paletteOpen, setPaletteOpen] = useState(false);

  /** Any valid session cookie (administrator sign-in or access-key file browser). */
  const [sessionValid, setSessionValid] = useState(false);
  const [sessionCaps, setSessionCaps] = useState(() =>
    deriveSessionCapabilities({ valid: false, admin_gui: false }),
  );
  const hasAdminSession = sessionCaps.adminGui;
  // One watch for both interfaces: the end of a backend outage reloads every list that shows it.
  useBackendRecoveryWatch(hasAdminSession);
  // The URL is the source of truth for the active bucket (browser.bucket).
  // Fall back to the s3client module state during the brief window before the
  // first bucket is chosen / synced.
  const activeBucket = browser.bucket || getBucket();
  urlBucketRef.current = browser.bucket;
  // The classic interface stays the default; a user who chose the new one (its URL, or its
  // main menu) is sent there from every screen. The address of an old admin page becomes its page.
  useEffect(() => {
    if (arriveOnMigratedScreen(search)) {
      const here = window.location.pathname + window.location.search;
      if (view === 'browser') navigate(toObjectsUrl(buildBrowserUrl(browser)), { replace: true });
      else if (view === 'upload') navigate(toObjectsUrl(buildBrowserUrl({ bucket: browser.bucket })), { replace: true });
      else if (target?.kind === 'page' && target.canonical) navigate(carryQuery(target.canonical, search), { replace: true });
      else navigate(withNextFlag(here), { replace: true });
    } else if (nextFlag && view === 'upload') {
      navigate(toObjectsUrl(buildBrowserUrl({ bucket: browser.bucket })), { replace: true });
    } else if (nextFlag && target?.kind === 'page' && target.canonical) {
      navigate(carryQuery(target.canonical, search), { replace: true });
    }
  }, [view, browser, navigate, search, nextFlag, target]);
  // The menu entry: remember the new interface, then open this screen's page there.
  const switchToNext = () =>
    switchToNextInterface({ view, browser, target, search, here: window.location.pathname + window.location.search }, navigate);
  // Maintenance (re-encryption) status for the active bucket. Polls fast
  // while a job runs; the banner self-dismisses on completion. Reads keep
  // working — only write affordances are disabled below.
  const bucketStatusQuery = useBucketMaintenance(view === 'browser' && canSeeBucket(identity, activeBucket) ? activeBucket : null);
  const bucketStatus = bucketStatusQuery.data;
  const runningBulk = useMemo(() => bucketStatus?.bulk ?? [], [bucketStatus]);
  // The server's write gate decides: a migration that is being cancelled
  // (or cleans up after the switch) no longer blocks writes, so Upload and
  // Delete come back while its row is still active.
  const bucketBusy = bucketWritesBlocked(bucketStatus);
  // Canonicalize the URL once a bucket is active but absent from the path
  // (landing at bare /_/browse: the Sidebar selects the first bucket into
  // s3client module state, but nothing put it in the URL). Without the bucket
  // segment, buildBrowserUrl drops the prefix, so folder clicks silently no-op
  // until the user switches buckets. REPLACE (not push) so it doesn't add a
  // spurious history entry. Fixes the v1.3.1 "folders don't open at /_/browse".
  useEffect(() => {
    // Only a bucket that the list holds: a remembered one that is gone must not come back into the URL. The new interface picks its own.
    if (view === 'browser' && !objectsView && !browser.bucket && activeBucket && bucketNames?.includes(activeBucket)) {
      browserNavigate(buildBrowserUrl({ bucket: activeBucket }), { replace: true });
    }
  }, [view, objectsView, browser.bucket, activeBucket, bucketNames, browserNavigate]);
  const writablePrefixes = useMemo(
    () => writablePrefixesForBucket(identity, activeBucket),
    [identity, activeBucket],
  );
  const bucketUnlisted =
    view === 'browser' && !!browser.bucket && bucketNames !== null && bucketNames.length > 0 && !bucketNames.includes(browser.bucket);
  // An account whose rules reach no part of the bucket gets a refusal for every request: ask none, show it missing.
  const noAccess = view === 'browser' && knowsNoAccess(identity, browser.bucket);
  // A bucket that is unlisted, or listed with its backend flagged, asks the server: "missing" and "backend down" differ.
  const bucketDoubtful = bucketUnlisted || noAccess || (view === 'browser' && flaggedBuckets.includes(browser.bucket));
  const availability = useBucketAvailability(browser.bucket, bucketDoubtful, flaggedBuckets.includes(browser.bucket), noAccess);
  const bucketMissing = bucketDoubtful && availability.state !== 'reachable';
  const s3 = useS3Browser({
    writablePrefixes,
    adminSession: hasAdminSession,
    bucket: browser.bucket,
    prefix: browser.prefix,
    q: browser.q,
    object: browser.object,
    navigateUrl: browserNavigate,
    // Settings, Upload and the docs keep the hook mounted: it lists nothing
    // there, nor for a linked bucket that does not exist.
    // Nor before the identity is known: an account that may not read the bucket would get a refusal.
    active: view === 'browser' && !bucketMissing && identity !== null,
  });

  const { previewObject, openPreview, closePreview, clearPreview } = useFilePreview(browser, navigate, s3.objects);

  // Set once `caps` is known: a non-admin's ⌘/Ctrl+, goes nowhere.
  const canAdminRef = useRef(false);
  // App-wide shortcuts: ⌘/Ctrl+, → Settings, ⌘/Ctrl+/ → Docs, ? → help.
  // Disabled on the connect/login screen so we don't hijack keys there.
  useGlobalShortcuts({
    onSettings: () => canAdminRef.current && navigate(nextFlag ? SETTINGS_HOME : buildViewUrl('admin')),
    onDocs: () => navigate(nextFlag ? docHref() : buildViewUrl('docs')),
    onHelp: showShortcuts,
    // The browser of the classic interface; Settings and the docs bind Ctrl+K themselves.
    onGoTo: !nextFlag && hasAdminSession && (view === 'browser' || view === 'upload') ? () => setPaletteOpen(true) : undefined,
    enabled: !needsConnect,
  });
  // Arrow-key navigation of the classic browser; the Objects screen runs its own.
  // Returns the keyboard cursor for ObjectTable to highlight + follow.
  const browserNav = useBrowserKeyboardNav({
    folders: s3.folders,
    objects: s3.objects,
    prefix: s3.prefix,
    navigate: s3.navigate,
    openInspector: s3.openInspector,
    enabled: view === 'browser' && !objectsView && !needsConnect,
  });
  const folderSize = useComputeSize();
  const computeSize = folderSize.compute;
  const reconnectS3 = s3.reconnect;
  const changeS3Bucket = s3.changeBucket;
  const cancelFolderSizes = folderSize.cancelAll;
  const computeFolderSize = useCallback((folderPrefix: string) => {
    if (!canRequestPrefixUsageScan(folderPrefix, s3.virtualFolders, hasAdminSession)) return;
    computeSize(folderPrefix);
  }, [computeSize, s3.virtualFolders, hasAdminSession]);

  const refreshSessionGate = useCallback(async () => {
    // No live session: skip the two session requests, which would only answer 401 (and the browser logs each one).
    if ((await hasLiveSession()) === false) {
      setSessionValid(false);
      setSessionCaps(deriveSessionCapabilities({ valid: false, admin_gui: false }));
      setNeedsConnect(true);
      return;
    }
    const restored = await initFromSession().catch(() => false);
    try {
      const session = await checkSession();
      setSessionValid(session.valid);
      setSessionCaps(deriveSessionCapabilities(session));
      setNeedsConnect(needsSignIn(restored, session));
    } catch {
      setSessionValid(false);
      setSessionCaps(deriveSessionCapabilities({ valid: false, admin_gui: false }));
      setNeedsConnect(needsSignIn(restored, null));
    }
  }, []);

  // ConnectPage tells us what kind of session it just established, so we can
  // light up (or gate) admin-only UI optimistically instead of waiting for the
  // checkSession round-trip. refreshSessionGate() still runs as the authoritative
  // reconcile — the optimistic set just avoids a flash of wrong capabilities.
  const onConnectComplete = useCallback((outcome: ConnectOutcome) => {
    setSignInNotice(null);
    if (outcome.warning) setToastNotice({ id: Date.now(), title: outcome.warning });
    setSessionCaps(
      deriveSessionCapabilities({ valid: true, admin_gui: outcome.kind === 'admin' }),
    );
    void refreshSessionGate();
    focusPageTitle();
  }, [refreshSessionGate]);

  // A sign-in inside a Settings gate (no reload) opens an admin session: every host and feature that waits for one follows at once.
  useEffect(() => onAdminSignIn(() => {
    setSessionValid(true);
    setSessionCaps(deriveSessionCapabilities({ valid: true, admin_gui: true }));
    void refreshSessionGate();
  }), [refreshSessionGate]);

  // THE session poller (AdminPage no longer runs its own). checkSession
  // throws on a 5xx / network blip, so the catch keeps the last-known
  // snapshot instead of ejecting the operator and losing unsaved edits. A
  // real valid→invalid answer, in any view, goes to the sign-in screen and
  // says why: the browser used to stay on screen (its S3 keys live in memory,
  // so it still listed files) with the bulk actions and folder sizes gone.
  const sessionValidRef = useRef(sessionValid);
  sessionValidRef.current = sessionValid;
  const sessionExpiredRef = useRef(() => {});
  const pollSession = useCallback(async () => {
    let session: { valid: boolean; admin_gui: boolean };
    try {
      session = (await hasLiveSession()) === false ? { valid: false, admin_gui: false } : await checkSession();
    } catch {
      return; /* keep last-known session snapshot on transient errors */
    }
    if (sessionValidRef.current && !session.valid) {
      sessionExpiredRef.current();
      return;
    }
    setSessionValid(session.valid);
    setSessionCaps(deriveSessionCapabilities(session));
  }, []);

  // Restore credentials from server-side session on mount; same path after ConnectPage.
  useEffect(() => {
    refreshSessionGate().catch(() => setNeedsConnect(true)).finally(() => {
      setSessionLoading(false);
    });
  }, [refreshSessionGate]);

  // A layout effect: the poller is armed in the commit that shows the page, not a task later.
  useLayoutEffect(() => {
    if (needsConnect || sessionLoading) return;
    const id = window.setInterval(() => void pollSession(), 5 * 60 * 1000);
    // A tab that comes back (a laptop that wakes up) checks at once, not up
    // to 5 minutes later.
    const onVisible = () => {
      if (document.visibilityState === 'visible') void pollSession();
    };
    document.addEventListener('visibilitychange', onVisible);
    return () => {
      clearInterval(id);
      document.removeEventListener('visibilitychange', onVisible);
    };
  }, [needsConnect, sessionLoading, pollSession]);

  // When session is restored and we're connected, reload the S3 browser
  // and fetch identity. Runs AFTER React commits the needsConnect state.
  useEffect(() => {
    if (!needsConnect && !sessionLoading) {
      // A re-run or unmount aborts the requests in flight: a stale answer
      // never sets the identity, and no request outlives its effect.
      const controller = new AbortController();
      const { signal } = controller;
      reconnectS3();
      (async () => {
        const nextIdentity = await whoami(signal);
        if (signal.aborted) return;
        if (nextIdentity.mode === 'iam' && !nextIdentity.user) {
          const creds = getCredentials();
          if (creds.accessKeyId && creds.secretAccessKey) {
            const resolved = await resolveIamIdentity(creds.accessKeyId, creds.secretAccessKey, signal);
            if (signal.aborted) return;
            if (resolved) {
              forgetUnseenRememberedBucket(resolved, urlBucketRef.current);
              setIdentity(resolved);
              return;
            }
          }
        }
        forgetUnseenRememberedBucket(nextIdentity, urlBucketRef.current);
        setIdentity(nextIdentity);
      })();
      return () => controller.abort();
    } else if (needsConnect) {
      setIdentity(null);
      setSessionValid(false);
      setSessionCaps(deriveSessionCapabilities({ valid: false, admin_gui: false }));
    }
  }, [needsConnect, reconnectS3, sessionLoading]);

  const screens = useBreakpoint();
  const openDoc = useOpenDocTitle();
  const subject = usePageSubject();
  const isMobile = !screens.md;
  const mainRef = useRef<HTMLElement>(null);

  // Clear folder size computations and preview when prefix or bucket changes.
  // The bucket must be a dep: sizes are keyed by folder prefix, so a
  // root-to-root bucket switch would otherwise keep bucket A's sizes under B.
  useEffect(() => {
    cancelFolderSizes();
    clearPreview();
  }, [cancelFolderSizes, clearPreview, s3.prefix, browser.bucket]);

  // Tab title follows the view, the bucket and the admin page. Keep the
  // unsaved-edits "● " marker that useDirtyGlobalIndicators owns.
  useEffect(() => {
    const route = target?.kind === 'page' ? target.route : null;
    const label = view === 'admin' ? adminTabLabel(target, subject, route && settingsItemName(route), headerForPath(subPath)?.title, nextFlag ? titleCase : undefined) : undefined;
    const marker = document.title.startsWith('● ') ? '● ' : '';
    document.title = marker + pageTitle(view, activeBucket, label, { folder: s3.prefix, doc: openDoc });
  }, [view, activeBucket, subPath, target, s3.prefix, openDoc, subject, nextFlag]);

  useFocusMainOnPlaceChange(mainRef, `${browser.bucket}\u0000${s3.prefix}`);

  // Focus management: move focus to main content area on view change
  useEffect(() => {
    mainRef.current?.focus();
  }, [view]);

  // One-time stale-credential check after first load.
  // If we have a valid session cookie, don't bounce to ConnectPage
  // when S3 calls fail — the user may lack S3 permissions or have a transient error.
  useEffect(() => {
    if (!s3.loading && !firstLoadDone) {
      setFirstLoadDone(true);
      if (!s3.connected && !sessionValid) {
        setNeedsConnect(true);
      }
    }
  }, [s3.loading, s3.connected, firstLoadDone, sessionValid]);

  // This tab's part of the end of a session: forget the keys and what the user read.
  const leaveSession = (after: 'sign-out' | 'sign-in-again') => {
    disconnect();
    if (after === 'sign-out') writeStorage('dg-session-user-signed-out', '1', 'session');
    setFirstLoadDone(false);
    setNeedsConnect(true);
    setIdentity(null);
    setSessionValid(false);
    setSessionCaps(deriveSessionCapabilities({ valid: false, admin_gui: false }));
    if (after === 'sign-out') navigate(buildViewUrl('browser'), { asked: true });
  };

  // THE end of a session: the sign-in screen next. Sign Out goes home; a sign-in that
  // stopped working (keys refused) stays at the URL, so the new sign-in returns there.
  const signOutChannel = useRef<BroadcastChannel | null>(null);
  const endSession = async (after: 'sign-out' | 'sign-in-again', asked = false) => {
    // Open input asks before the page goes away (R3-03); a tab that another tab signed out does not ask.
    if (!asked && !(await askBeforeDroppingEdits())) return false;
    try {
      await clearSessionCredentials();
      await adminLogout();
    } catch {
      /* still leave the app shell */
    }
    if (after === 'sign-out') signOutChannel.current?.postMessage('signed-out');
    leaveSession(after);
    return true;
  };
  const handleLogout = () => endSession('sign-out');
  // The tabs share one session, but each holds the S3 keys in memory: a Sign Out in one tab ends all.
  const leaveRef = useRef(leaveSession);
  leaveRef.current = leaveSession;
  useEffect(() => {
    const channel = new BroadcastChannel('dg-sign-out');
    channel.onmessage = () => leaveRef.current('sign-out');
    signOutChannel.current = channel;
    return () => channel.close();
  }, []);
  const signInAgain = () => void endSession('sign-in-again');

  // An admin request answered 401 (or "admin session required"): the session
  // is gone on the server, so go back to the sign-in screen and say why.
  const leavingAdmin = useRef(false);
  const handleSessionExpired = async () => {
    // A demoted or disabled account: the sentence says so, a new sign-in would not help, and the admin pages close.
    if (leavingAdmin.current) return;
    const why = await sessionEndKind();
    if (why !== 'ended') {
      leavingAdmin.current = true;
      const text = ADMIN_FAILURE[why].text;
      const session = await checkSession().catch(() => null);
      // A session that may no longer act at all (a login-as admin, a disabled user): the sign-in screen, with the reason.
      if (session && !session.valid) {
        if (nextFlag) setSignInNotice(text);
        else message.warning(text);
        await endSession('sign-out', true);
        leavingAdmin.current = false;
        return;
      }
      if (nextFlag) setToastNotice({ id: Date.now(), title: text });
      else message.warning(text);
      if (session) {
        setSessionValid(session.valid);
        setSessionCaps(deriveSessionCapabilities(session));
      }
      navigateToBrowse();
      window.setTimeout(() => { leavingAdmin.current = false; }, 2000);
      return;
    }
    // Unsaved input: sign in again over the page, so the form stays (R3-03). A cancel falls through to the question.
    const again = hasEditsToDrop() ? await requestRelogin({ background: true }) : false;
    if (again) {
      const back = again === 'other-user' ? 'You are signed in as another user. Check your changes before you save them.' : 'You are signed in again. Your changes are still here.';
      if (nextFlag) setToastNotice({ id: Date.now(), title: back });
      else message.success(back);
      return;
    }
    // The question comes first: the sign-in screen would drop a typed form (R3-03). "Keep editing" stays on the page.
    if (!(await askBeforeDroppingEdits())) {
      if (nextFlag) setToastNotice({ id: Date.now(), title: SESSION_EXPIRED_TEXT });
      else message.warning(SESSION_EXPIRED_TEXT);
      return;
    }
    if (nextFlag) setSignInNotice(SESSION_EXPIRED_TEXT);
    else message.warning(SESSION_EXPIRED_TEXT);
    void endSession('sign-out', true);
  };
  sessionExpiredRef.current = handleSessionExpired;
  useEffect(() => registerAccountLostHandler(() => void sessionExpiredRef.current()), []);

  const viewRef = useRef(view);
  viewRef.current = view;
  const handleBucketChange = useCallback((newBucket: string, how?: 'fallback') => {
    // A bucket chosen by the list leaves the page as it is (the Sidebar set the module bucket already).
    if (how === 'fallback' && viewRef.current !== 'browser') return;
    // changeBucket() already navigates the URL to /browse/<bucket>/ (PUSH).
    changeS3Bucket(newBucket);
  }, [changeS3Bucket]);

  const currentAccessKey = getCredentials().accessKeyId || undefined;
  // A running bulk job changes objects page by page: reload the listing each
  // time it reports progress, and once more when it ends.
  const deleteProgress = runningBulk.map((j) => `${j.id}:${j.objects_done}`).join(',');
  const { mutate: reloadListing } = s3;
  const seenDeleteProgress = useRef(deleteProgress);
  useEffect(() => {
    if (seenDeleteProgress.current === deleteProgress) return;
    seenDeleteProgress.current = deleteProgress;
    reloadListing();
  }, [deleteProgress, reloadListing]);

  const inspectedKey = s3.inspectorObject?.key ?? null;
  const caps = useMemo(
    () =>
      deriveBrowserCapabilities({
        identity,
        session: sessionCaps,
        bucket: activeBucket,
        prefix: s3.prefix,
        bucketBusy,
        writablePrefixes,
        selectedKeys: s3.selectedKeys,
        inspectedKey,
      }),
    [identity, sessionCaps, activeBucket, s3.prefix, bucketBusy, writablePrefixes, s3.selectedKeys, inspectedKey],
  );
  // A session can also belong to a non-admin external SSO user. Only
  // show Settings after whoami resolves admin/open/bootstrap authority.
  const { canAdmin, canCreateBucket, canUpload } = caps;
  canAdminRef.current = canAdmin;
  // A folder without write access offers no Upload entry (R1-13); the upload page still opens by its address.
  const uploadOffered = uploadEntryOffered(view, caps);
  // No bucket in the list, none to add and no way in: no sidebar column, and no filter or refresh in the header.
  const sideEmpty = bucketCount === 0 && !bucketsNeedSignIn && !canCreateBucket && !uploadOffered;
  // The upload page opens at the folder the user is in, even a read-only one:
  // it says so there and offers the writable prefixes (never a silent move).
  const uploadPrefix = s3.prefix;
  const canWriteUploadPrefix = useCallback(
    (p: string) => canUse(identity, 'write', activeBucket, p),
    [identity, activeBucket],
  );
  const who = identitySummary(identity, currentAccessKey);
  const openSettings = () => navigate(buildViewUrl('admin'));
  // Settings has ONE entry point per screen: the labelled TopBar button when
  // it is there (visible, one click), else the account-menu entry.
  const accountMenu = (includeBrowserToggles = false, topBarHasSettings = false) => (
    <AccountMenu
      identityLabel={who.name}
      identityDetail={who.detail}
      onBrowserClick={view === 'browser' ? undefined : () => navigate(buildViewUrl('browser'))}
      onSettingsClick={showsSettingsEntry(canAdmin, view, topBarHasSettings) ? openSettings : undefined}
      onDocsClick={view === 'docs' ? undefined : () => navigate(buildViewUrl('docs'))}
      onLogout={handleLogout}
      onSwitchToNext={switchToNext}
      showHidden={includeBrowserToggles ? s3.showHidden : undefined}
      onToggleHidden={includeBrowserToggles ? () => s3.setShowHidden(!s3.showHidden) : undefined}
      placement="down"
      compact
      avatarOnly
    />
  );
  const requestCreateBucket = () => {
    if (!canCreateBucket) return;
    navigate(buildViewUrl('browser'));
    setSiderOpen(true);
    setCreateBucketFocusSignal((n) => n + 1);
  };
  const openUpload = () => {
    if (!uploadOffered) return;
    // Capture the destination BEFORE the URL changes: navigating to /_/upload
    // resets browser.prefix (and so uploadPrefix) to '', which would seed the
    // upload view at bucket root instead of the folder the user is in.
    setUploadSeedPrefix(uploadPrefix);
    navigate(buildViewUrl('upload'));
    setSiderOpen(false);
  };
  // Finder→Chrome drop on the browser: stage the files (folders already
  // flattened to real files by DropZone) and open the Upload view at the
  // current folder so the user confirms/adjusts the destination before
  // committing — rather than silently uploading in place.
  const handleBrowserDrop = useCallback((files: File[]) => {
    if (!uploadOffered || files.length === 0) return;
    setDroppedFiles(files);
    // Same prefix capture as openUpload — see the comment there.
    setUploadSeedPrefix(uploadPrefix);
    navigate(buildViewUrl('upload'));
    setSiderOpen(false);
  }, [uploadOffered, uploadPrefix, navigate]);

  // Stable context value so consumers of `useNavigation()` (AdminPage,
  // Sidebar, TopBar) don't re-render on every App render. Previously
  // the inline `value={{ navigate, subPath }}` allocated a fresh
  // object each time, which React treats as a changed context → every
  // consumer re-renders, cascading into every admin panel's
  // data-fetch effect. `navigate` is already `useCallback`'d;
  // `subPath` is derived state that only changes on actual navigation.
  //
  // MUST be declared before any early return below — otherwise the
  // hook count differs between "loading" and "ready" renders and
  // React throws #310 (rendered more hooks than previous render).
  const navValue = useMemo(() => ({ navigate, subPath }), [navigate, subPath]);

  if (sessionLoading) {
    if (nextFlag) return <NextGateLoading label="Restoring the session" />;
    return (
      <div role="status" aria-busy="true" style={{ display: 'flex', justifyContent: 'center', alignItems: 'center', minHeight: '100vh' }}>
        <Spin size="large" description="Restoring session…" />
      </div>
    );
  }

  if (needsConnect) {
    if (nextFlag) return <NextSignIn onConnect={onConnectComplete} showError={hasCredentials()} notice={signInNotice ?? undefined} />;
    return (
      <ConnectPage
        onConnect={onConnectComplete}
        showError={hasCredentials()}
      />
    );
  }

  // The new interface: one frame around its screens, so a switch keeps its toast region.
  const nextScreen = objectsView ? 'objects' : nextFlag && target ? 'settings' : nextFlag && view === 'docs' ? 'docs' : null;
  if (nextScreen) {
    return (
      <NavigationContext.Provider value={navValue}>
        <NextFrameScreen uploads={nextUploads} navigate={navigate} canAdmin={canAdmin} adminSession={hasAdminSession} includeOrigins={sessionCaps.canLoadBucketOrigins} who={who} identity={identity} notice={toastNotice ?? undefined}>
          {nextScreen === 'objects' && (
            <ObjectsScreen
              bucket={browser.bucket}
              search={search}
              s3={s3}
              caps={caps}
              identity={identity}
              includeBucketOrigins={sessionCaps.canLoadBucketOrigins}
              adminSession={hasAdminSession}
              filesOnlyKey={showsFilesOnlyTip(identity?.mode, sessionCaps, canAdmin) ? (currentAccessKey ?? who.name) : undefined}
              writesBlocked={bucketBusy}
              runningJobs={runningBulk.length}
              bulkJobs={runningBulk}
              navigate={navigate}
              uploads={canUpload ? nextUploads : undefined}
              checkUploadLimits={sessionCaps.canFetchFullAdminConfig}
              onLogout={hasSessionToEnd(identity?.mode, hasAdminSession) ? handleLogout : undefined}
              onShowShortcuts={showShortcuts}
              onSessionExpired={handleSessionExpired}
              onSignIn={signInAgain}
            />
          )}
          {nextScreen === 'settings' && target && (
            <SettingsScreen
              target={target}
              search={search}
              version={identity?.version}
              navigate={navigate}
              onLogout={handleLogout}
              onShowShortcuts={showShortcuts}
              onSessionExpired={handleSessionExpired}
              onBack={navigateToBrowse}
            />
          )}
          {nextScreen === 'docs' && (
            <NextDocsScreen
              docId={subPath || undefined}
              navigate={navigate}
              canAdmin={canAdmin}
              onShowShortcuts={showShortcuts}
              onLogout={hasSessionToEnd(identity?.mode, hasAdminSession) ? handleLogout : undefined}
            />
          )}
        </NextFrameScreen>
        {hasAdminSession && <NextRelogin />}
        <NextStorageConfirmHost />
        {shortcutsOpen && <ShortcutsDialog screen={nextScreen} canAdmin={canAdmin} onClose={() => setShortcutsOpen(false)} />}
      </NavigationContext.Provider>
    );
  }

  let content: ReactNode;
  if (view === 'admin') {
    content = (
      <AdminScreen
        onBack={navigateToBrowse}
        onSessionExpired={navigateToBrowse}
        subPath={subPath}
        search={search}
        accountMenu={accountMenu()}
        canAdmin={canAdmin}
        onShowShortcuts={showShortcuts}
        proxyVersion={identity?.version}
        onSwitchToNext={switchToNext}
      />
    );
  } else if (view === 'docs') {
    content = (
      <DocsScreen onBack={navigateToBrowse} docId={subPath || undefined} accountMenu={accountMenu()} onShowShortcuts={showShortcuts} />
    );
  } else if (view === 'upload') {
    content = (
      <UploadScreen
        canUpload={canUpload}
        bucketCount={bucketCount}
        prefix={uploadSeedPrefix ?? uploadPrefix}
        canWrite={canWriteUploadPrefix}
        writablePrefixes={writablePrefixes}
        checkLimits={sessionCaps.canFetchFullAdminConfig}
        canList={caps.canListObject}
        canRead={caps.canReadObject}
        initialFiles={droppedFiles}
        onConsumeInitialFiles={() => setDroppedFiles([])}
        onBack={navigateToBrowse}
        onDone={() => s3.mutate()}
        onFinish={(destPrefix) => {
          if (activeBucket) {
            navigate(buildBrowserUrl({ bucket: activeBucket, prefix: destPrefix }));
          } else {
            navigateToBrowse();
          }
        }}
      />
    );
  } else if (bucketMissing) {
    content = (
      <MissingBucketScreen
        bucket={browser.bucket}
        buckets={bucketNames ?? []}
        onOpenBucket={handleBucketChange}
        availability={availability.state}
        onRetry={availability.recheck}
        busy={availability.busy}
        checkedAt={availability.checkedAt}
      />
    );
  } else {
    content = (
      <BrowserScreen
        s3={s3}
        bucket={activeBucket}
        caps={caps}
        identity={identity}
        jobs={{
          active: bucketStatus?.active ?? null,
          bulk: runningBulk,
          writesBlocked: bucketBusy,
          refetch: () => void bucketStatusQuery.refetch(),
        }}
        bucketCount={bucketCount}
        signInNeeded={bucketsNeedSignIn}
        onSignIn={signInAgain}
        isMobile={isMobile}
        folderSizes={{
          sizes: folderSize.sizes,
          canScan: hasAdminSession,
          onCompute: computeFolderSize,
          onCancel: folderSize.cancel,
          onAutoPopulate: hasAdminSession ? folderSize.autoPopulate : undefined,
        }}
        cursor={{
          key: browserNav.cursorKey,
          onChange: browserNav.setCursorKey,
          onRowOrderChange: browserNav.setRowOrder,
        }}
        onPreview={openPreview}
        onUpload={openUpload}
        onCreateBucket={requestCreateBucket}
        onSessionExpired={handleSessionExpired}
      />
    );
  }

  return (
    <NavigationContext.Provider value={navValue}>
    {/* A fixed height, not a minimum: the main area scrolls inside it, so the page never gets a second scroll. */}
    <Layout style={{ height: '100dvh', background: colors.BG_BASE }}>
      {/* Skip to content link */}
      <a href="#main-content" className="sr-only sr-only-focusable">
        Skip to main content
      </a>

      <Layout style={{ flexDirection: 'row', flex: 1 }}>
        {!FULLSCREEN_VIEWS.has(view) && (
          <Sidebar
            onUploadClick={openUpload}
            onBucketChange={handleBucketChange}
            activeBucket={activeBucket}
            onBucketsChanged={setBucketCount}
            hideWhenEmpty={sideEmpty}
            onBucketNamesChanged={handleBucketNames}
            createBucketFocusSignal={createBucketFocusSignal}
            canCreateBucket={canCreateBucket}
            canDeleteBucket={(bucket) => canUse(identity, 'admin', bucket)}
            canUpload={uploadOffered}
            canAdmin={canAdmin}
            includeBucketOrigins={sessionCaps.canLoadBucketOrigins}
            open={siderOpen}
            onClose={() => setSiderOpen(false)}
            isMobile={isMobile}
            proxyVersion={identity?.version}
            proxyBuildTime={identity?.build_time}
            onHomeClick={navigateToBrowse}
            onSignInNeeded={setBucketsNeedSignIn}
            onSignIn={signInAgain}
          />
        )}

        <Layout style={{ flex: 1, background: colors.BG_BASE }}>
          {!FULLSCREEN_VIEWS.has(view) && (
            <TopBar
              bucket={activeBucket}
              prefix={s3.prefix}
              onNavigate={s3.navigate}
              isMobile={isMobile}
              onMenuClick={() => setSiderOpen(true)}
              noBuckets={sideEmpty}
              onRefresh={s3.mutate}
              canRefresh={caps.canReadFolder}
              searchQuery={s3.searchQuery}
              onSearchChange={s3.setSearchQuery}
              refreshing={s3.refreshing}
              canAdmin={canAdmin}
              onShowShortcuts={showShortcuts}
              accountMenu={accountMenu(true, canAdmin)}
              onOpenSettings={canAdmin ? openSettings : undefined}
              deltaSummary={view === 'browser' ? s3.deltaSummary : null}
              bucketMissing={bucketMissing}
              onUpload={uploadOffered ? openUpload : undefined}
            />
          )}

          <ProxyDownNotice />
          <main id="main-content" ref={mainRef} tabIndex={-1} style={{ outline: 'none', flex: 1, overflow: 'auto', display: 'flex', flexDirection: 'column' }}>
            {/* The one level-1 heading: names the view for assistive tech
                (the upload page and an open doc render their own visible h1). */}
            {view !== 'upload' && !(view === 'docs' && openDoc) && <h1 className="sr-only">{pageHeading(view, activeBucket, { folder: s3.prefix, doc: openDoc })}</h1>}
            {/* A plain div: AntD's Layout.Content is a second <main>. */}
            <div style={{ display: 'flex', flexDirection: 'column', flex: 1, minHeight: 0, position: 'relative' }}>
              {view === 'browser' && <StorageBanner enabled={hasAdminSession && canAdmin} onFix={() => navigate(buildViewUrl('admin', 'system'))} />}
              <FileBrowserSessionTip visible={view === 'browser' && showsFilesOnlyTip(identity?.mode, sessionCaps, canAdmin)} userKey={currentAccessKey ?? who.name} />
              {content}
            </div>
          </main>
        </Layout>
      </Layout>

      <InspectorPanel
        object={s3.inspectorObject}
        onClose={s3.closeInspector}
        onDeleted={s3.removeObject}
        onPreview={openPreview}
        isMobile={isMobile}
        canDelete={caps.canDeleteInspected}
        canRead={caps.canReadInspected}
        canList={identity === null ? null : s3.inspectorObject !== null && caps.canListObject(s3.inspectorObject.key)}
        hasAdminSession={sessionCaps.canFetchFullAdminConfig}
        bucket={browser.bucket}
      />

      {/* Outside Settings (which mounts its own), an admin session that
          expires still asks to sign in again instead of signing out. */}
      {view !== 'admin' && hasAdminSession && <ReloginModal />}
      <FilePreview
        open={previewObject !== null}
        object={previewObject}
        bucket={browser.bucket}
        onClose={closePreview}
      />
      {shortcutsOpen && (
        <ShortcutsHelp open={shortcutsOpen} canAdmin={canAdmin} onClose={() => setShortcutsOpen(false)} />
      )}
      {paletteOpen && (
        <PaletteScreen
          open
          onClose={() => setPaletteOpen(false)}
          onNavigateAdmin={(path) => {
            setPaletteOpen(false);
            navigate(buildViewUrl('admin', path));
          }}
        />
      )}
      {view === 'browser' && caps.canWriteFolder && <DropZone onDrop={handleBrowserDrop} prefix={s3.prefix} />}
    </Layout>
    <StorageConfirmHost />
    </NavigationContext.Provider>
  );
}
