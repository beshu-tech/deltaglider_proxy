import { flushSync } from 'react-dom';
import { useCallback, useEffect, useMemo, useRef, useState, type FocusEvent as ReactFocusEvent, type KeyboardEvent as ReactKeyboardEvent, type ReactNode } from 'react';
import { Link, RouterProvider } from 'react-aria-components';
import '../kit/kit.css';
import './next.css';
import type { S3Browser } from '../useS3Browser';
import type { BrowserCapabilities } from '../browserCapabilities';
import type { WhoamiResponse } from '../adminApi/whoami';
import type { BrowserRow, SortColumn } from '../browserNav';
import { buildBrowserUrl, type BrowserLocation } from '../urlState';
import { parseSort, toBrowseUrl, toObjectsUrl, withObjectsSort } from '../objectsUrl';
import { useMainMenu } from './interfaceMenu';
import { SETTINGS_HOME, settingsHref, switcherViews } from './settingsNav';
import { docHref } from './docsView';
import { useDemoData } from '../hooks/useDemoData';
import { useBucketAvailability } from '../hooks/useBucketAvailability';
import { defaultBucket } from '../bucketAvailability';
import { knowsNoAccess } from '../permissions';
import { getBucket, getCredentials } from '../s3client';
import { deleteJobMessage, deleteTarget } from '../bulkDelete';
import { bulkProgressPercent, bulkProgressText } from '../bulkBatches';
import { conflictConfirm, type ConflictResolver } from '../bulkConflicts';
import { OVERWRITE_ANSWERS } from '../overwriteWords';
import { ScanningLine } from './ScanningLine';
import { storageChip } from '../deltaSummary';
import { isNoS3Keys, isSessionExpired } from '../errorHandling';
import { needsSignIn } from '../plainError';
import { failureToast, failureText } from './errorText';
import { CompressedNote, FilesOnlyTip } from './ListingNotes';
import { MISSING_ON_BACKEND_HINT, NO_BUCKET_VISIBLE_HINT, MISSING_ON_BACKEND_RE, cannotListHint, onlyHiddenHint, nothingStoredHint } from '../listingNotes';
import { formatBytes, prefixSegments, quantity } from '../utils';
import { RelativeTime } from '../components/RelativeTime';
import { runningInto } from './uploadsView';
import { isCommandCombo } from '../keyboard';
import { useBrowserKeyboardNav } from '../useBrowserKeyboardNav';
import { useIsNarrow } from '../useIsNarrow';
import { BREAKPOINT } from '../components/shared-styles';
import { BUCKET_FILTER_MIN, filterBuckets, groupBucketsByBackend } from '../sidebarLayout';
import { Button, DrawerToggle, IconButton } from '../kit/Button';
import { Checkbox } from '../kit/Checkbox';
import { DataTable, type Column } from '../kit/DataTable';
import { NO_VALUE, paneMode, type MenuEntry, type TableSort } from '../kit/logic';
import { objectRowKey, parseRowKey, splitRowKeys, type RowKey } from '../rowKey';
import { Dialog, type DialogTarget } from '../kit/Dialog';
import { Drawer } from '../kit/Drawer';
import { focusOpener, isTextEntry, returnFocus, useFocusKeeper } from '../kit/focus';
import { Icon } from '../kit/Icon';
import { MenuButton, MenuGap } from '../kit/Menu';
import { PathBar } from '../kit/PathBar';
import { ActionBar, Banner, TopBar, ViewSwitcher, type SwitcherView } from '../kit/Shell';
import { SidebarTree, type TreeGroup } from '../kit/SidebarTree';
import { LoadingState, Placeholder } from '../kit/StatePage';
import { useToast } from '../kit/toastContext';
import DetailsPane from './DetailsPane';
import UploadDialog from './UploadDialog';
import { useCopy, useDownload } from './useObjectActions';
import TransferDialog from './TransferDialog';
import ShareDialog from './ShareDialog';
import NewFolderDialog from './NewFolderDialog';
import { NewBucketFlow } from './BucketsPage';
import RenameDialog from './RenameDialog';
import SearchPanel from './SearchPanel';
import { folderOf, parseSearchView, requestSearchStart, withSearchView } from './searchView';
import { useBucketList } from './useBucketList';
import { UploadList } from './UploadList';
import { useUploadFlow } from './useUploadFlow';
import { useOpenGoTo, useUploadsArrived } from './frameContext';
import type { NextUploads } from './useNextUploads';
import { useUploadLimits } from '../queries/uploadLimits';
import { useAllUsage, useInvalidateUsage } from '../queries/bucketScans';
import { useBucketScanQueue } from '../hooks/useBucketScanQueue';
import { counterOf } from '../usageCounter';
import { formatClockShort } from '../dateTime';
import { useDownBackends } from '../queries/backends';
import { useAdminConfig } from '../queries/config';
import { bucketPolicyFor } from '../bucketPolicyLookup';
import { publicScope, publicScopeText, type PublicScope } from '../bucketPublic';
import { useStorageStatus } from '../queries/storageStatus';
import { indexUsage, isAdminStatus } from '../adminApi';
import { storageBannerCopy } from '../storageStatusView';
import { collectDroppedFiles, EMPTY_FOLDER_REASON, emptyDropMessage, skippedDropMessage } from '../droppedFiles';
import { useBannerDismissal } from '../bannerDismissal';
import { ROWS_PER_PAGE, barReasons, bucketSavingsText, bucketTotalCaption, bulkDeleteDialog, drawnRows, filterByName, filterNote, listingCaption, objectsBanner, orderedRows, pagingNote, savingsCaption, selectedTitle, selectionCount, signInText, transferToast } from './objectsView';
import { undoable } from './delayedDelete';
import { useDelayedDelete } from './useDelayedDelete';
import type { MaintenanceJobView } from '../maintenanceStatus';
import { pageHeading } from '../pageTitle';
import TruncatedName from '../components/TruncatedName';
import { showText } from '../displayText';
import { NextProxyDownNotice } from './ProxyDownNotice';
import { isActionBarKey } from './shortcuts';

declare module 'react-aria-components' {
  interface RouterConfig {
    // A link that opens the details pane goes through the browser hook, so Back closes the pane.
    routerOptions: { inspect?: string };
  }
}

const STORAGE_SETTINGS = settingsHref({ page: 'system' });
const BACKENDS = settingsHref({ page: 'backends' });

export interface ObjectsPageProps {
  s3: S3Browser;
  caps: BrowserCapabilities;
  identity: WhoamiResponse | null;
  /** The bucket of the URL ('' before one is chosen). */
  bucket: string;
  /** The query string of the URL (the sort lives there). */
  search: string;
  includeBucketOrigins: boolean;
  /** An administrator sign-in: only then the admin-only savings and backend health are read. */
  adminSession: boolean;
  /** Set for an access-key session (files only until an administrator signs in): the user the tip is closed for. */
  filesOnlyKey?: string;
  writesBlocked: boolean;
  runningJobs: number;
  /** The delete, copy and move jobs of the bucket that this session may see (the bucket status poll); `own` marks its own. */
  bulkJobs?: readonly MaintenanceJobView[];
  /** The app router's navigate (full URLs). */
  navigate: (url: string, opts?: { replace?: boolean }) => void;
  /** The upload queue App owns; undefined when this session cannot upload. */
  uploads?: NextUploads;
  /** The session may read the bucket quota (admin API) for the upload pre-check. */
  checkUploadLimits?: boolean;
  /** Undefined when no session can end (open access): no Sign Out. */
  onLogout?: () => void;
  onShowShortcuts: () => void;
  onSessionExpired: () => void;
  /** The keys stopped working: end the session and sign in again at this URL. */
  onSignIn: () => void;
}

interface AskBase {
  title: string;
  body: string[];
  actionLabel: string;
  safeLabel?: string;
  /** The action's work, run with the dialog open: null when done, else what went wrong. */
  work?: () => Promise<string | null>;
  busyLabel?: string;
}
/** A destructive question names what it acts on, as the kit's Dialog requires. */
type AskKind = { destructive: true; target: DialogTarget } | { destructive?: false; target?: DialogTarget };
type AskInput = AskBase & AskKind;
type Ask = AskInput & { resolve: (answer: 'cancel' | 'safe' | 'action') => void };

/** The Objects screen: buckets, the folder listing, selection mode and the details pane. NextFrame is around it. */
export default function ObjectsPage({
  s3, caps, identity, bucket, search, includeBucketOrigins, adminSession, filesOnlyKey, writesBlocked, runningJobs, bulkJobs,
  navigate, uploads, checkUploadLimits = false, onLogout, onShowShortcuts, onSessionExpired, onSignIn,
}: ObjectsPageProps) {
  const toast = useToast();
  const copy = useCopy();
  const download = useDownload();
  const sort = parseSort(search);
  const prefix = s3.prefix;
  const q = s3.searchQuery;
  const find = parseSearchView(search);
  const openKey = s3.inspectorObject?.key ?? null;

  const phone = useIsNarrow(BREAKPOINT.phone);
  const narrowShell = useIsNarrow(BREAKPOINT.shell);
  const [width, setWidth] = useState(() => window.innerWidth);
  useEffect(() => {
    const onResize = () => setWidth(window.innerWidth);
    window.addEventListener('resize', onResize);
    return () => window.removeEventListener('resize', onResize);
  }, []);
  const mode = paneMode(width, BREAKPOINT.wide, BREAKPOINT.phone);

  // ── URLs: every link of the screen is a real href ──
  const href = useCallback(
    (loc: Partial<BrowserLocation>) => toObjectsUrl(buildBrowserUrl(loc), sort),
    [sort],
  );
  const folderHref = (p: string) => href({ bucket, prefix: p });
  const objectHref = (key: string) => href({ bucket, prefix, q, object: key });
  const routerNavigate = useCallback(
    (to: string, opts?: { inspect?: string }) => {
      if (opts?.inspect) s3.openInspector(opts.inspect);
      else navigate(to);
    },
    [navigate, s3],
  );

  // ── Buckets ──
  const { buckets, error: bucketsError, signIn: bucketsSignIn, noKeys: bucketsNoKeys, reload: reloadBuckets } = useBucketList(includeBucketOrigins);
  // Only a new sign-in cures this: every state that shows it offers Sign In.
  const signInNeeded = bucketsSignIn || needsSignIn(s3.error);
  const signInButton = <Button variant="pill" onPress={onSignIn}>Sign In…</Button>;
  const [bucketFilter, setBucketFilter] = useState('');
  useEffect(() => {
    if (bucket || !buckets || buckets.length === 0) return;
    // The bucket the user used last, when it is listed; else the first one that answers.
    const first = defaultBucket(buckets, getBucket());
    if (first) navigate(href({ bucket: first.name }), { replace: true });
  }, [bucket, buckets, href, navigate]);
  const bucketUnlisted = Boolean(bucket) && buckets !== null && !buckets.some((b) => b.name === bucket);
  // A bucket that is unlisted, or listed with its backend flagged, asks the server: "missing" and "backend down" differ.
  const noAccess = knowsNoAccess(identity, bucket);
  const bucketDoubtful = bucketUnlisted || noAccess || Boolean(buckets?.some((b) => b.name === bucket && b.unavailable));
  const availability = useBucketAvailability(bucket, bucketDoubtful, Boolean(buckets?.some((b) => b.name === bucket && b.unavailable)), noAccess);
  const bucketMissing = bucketDoubtful && availability.state !== 'reachable';
  // Admin endpoints: a session that is not an administrator sends none of these.
  const usage = useAllUsage(adminSession);
  const invalidateUsage = useInvalidateUsage();
  // A bucket scan replaces the counter and every folder snapshot; the list reads them again when it ends.
  const rescan = useBucketScanQueue(
    () => {
      invalidateUsage();
      s3.mutate();
    },
    (text) => toast({ title: text }),
    (name) => toast({ title: `Scan of ${name} finished` }),
  );
  const rescanning = rescan.queue.length > 0;
  const counters = useMemo(() => indexUsage(usage.data).counters, [usage.data]);
  const down = useDownBackends({ enabled: adminSession });
  // The admin config says which buckets anonymous clients read and what each quota is.
  const adminConfig = useAdminConfig({ enabled: adminSession });
  const storageStatus = useStorageStatus(adminSession);
  // Upload, Filter and the Folder Menu act on a folder: none without a sign-in, a bucket to open or a bucket in the list.
  const folderActions = !signInNeeded && !bucketMissing && buckets?.length !== 0;
  // Search Bucket… replaces the listing of the folder on screen (its URL holds the text).
  const searchOpen = find.open && folderActions && Boolean(bucket);
  // Uploads go into the folder on screen: only with write access there.
  const uploadHere = folderActions && buckets !== null && caps.canWriteFolder && uploads !== undefined;
  const groups: TreeGroup[] = useMemo(() => {
    const shown = filterBuckets(buckets ?? [], bucketFilter);
    const toRows = (list: typeof shown) =>
      list.map((b) => ({
        id: b.name,
        label: b.name,
        href: href({ bucket: b.name }),
        meta: b.unavailable ? 'Unavailable' : bucketMeta(bucketSavingsText(counterOf(counters[b.name])), Boolean(b.backend?.encryptedAtRest), adminSession ? publicScope(adminConfig.data, b.name) : null),
      }));
    const byBackend = groupBucketsByBackend(shown);
    return byBackend
      ? byBackend.map((g) => ({ parent: g.backend ?? 'Other', rows: toRows(g.buckets) }))
      : [{ parent: null, rows: toRows(shown) }];
  }, [buckets, bucketFilter, href, counters, adminSession, adminConfig.data]);

  // ── Rows ──
  // A delete with Undo takes its rows out of the list at once; Undo brings them back.
  const delayed = useDelayedDelete({ toast, refresh: s3.mutate, onSignIn });
  const { isHidden, listingChanged, announcePending } = delayed;
  useEffect(() => listingChanged(bucket, s3.objects), [bucket, s3.objects, listingChanged]);
  // A delete of this session that still waits (a reload, another tab): its notice with Undo.
  useEffect(() => {
    if (bulkJobs) announcePending(bucket, bulkJobs);
  }, [bucket, bulkJobs, announcePending]);
  // A folder's own marker (New Folder) is not a row.
  // The hook filters by full key (classic); the name filter keeps only names that hold the query.
  // Rows of a delete that waits for its Undo leave the list at once.
  const listed = useMemo(() => s3.objects.filter((o) => !isHidden(bucket, o.key)), [s3.objects, isHidden, bucket]);
  const named = useMemo(() => filterByName(s3.folders, listed, prefix, q), [s3.folders, listed, prefix, q]);
  const objects = named.objects;
  // What "N of M" counts against while a filter is set: the rows before it.
  const filteredOf = q ? { folders: s3.unfiltered.folders.length, objects: s3.unfiltered.objects.filter((o) => !isHidden(bucket, o.key)).length } : undefined;
  const rows = useMemo(() => orderedRows(named.folders, objects, prefix, sort), [named.folders, objects, prefix, sort]);
  const note = filterNote({ q, truncated: s3.isTruncated, shown: rows.length });
  const selectionMode = s3.selectedKeys.size > 0 || s3.bulkRunning;
  const allSelected = rows.length > 0 && rows.every((r) => s3.selectedKeys.has(r.rowKey));

  // ── Dialogs ──
  const [ask, setAsk] = useState<Ask | null>(null);
  const question = (a: AskInput) =>
    new Promise<'cancel' | 'safe' | 'action'>((resolve) => setAsk({ ...a, resolve }));
  const answer = (choice: 'cancel' | 'safe' | 'action') => {
    ask?.resolve(choice);
    setAsk(null);
  };
  // A transfer of the selection, or of one row (its row menu): that row is the selection only once it runs.
  const [transfer, setTransfer] = useState<{ action: 'copy' | 'move'; row?: RowKey } | null>(null);
  const [queued, setQueued] = useState<{ action: 'copy' | 'move'; bucket: string; prefix: string; done: (message: string | null) => void } | null>(null);
  const [about, setAbout] = useState(false);
  const [share, setShare] = useState<string | null>(null);
  const [newFolder, setNewFolder] = useState(false);
  const [creatingBucket, setCreatingBucket] = useState(false);
  const [rename, setRename] = useState<string | null>(null);
  const [drawerOpen, setDrawerOpen] = useState(false);
  const closeDrawer = useCallback(() => setDrawerOpen(false), []);
  const [filterOpen, setFilterOpen] = useState(false);
  // What had focus when the filter opened (the Filter button, or the control `/` was pressed in): Esc gives it back.
  const filterOpener = useRef<HTMLElement | null>(null);
  const filterInput = useRef<HTMLInputElement>(null);
  const mainRef = useRef<HTMLElement>(null);
  const bodyRef = useRef<HTMLDivElement>(null);
  const [uploadOpen, setUploadOpen] = useState(false);
  const dialogOpen = ask !== null || transfer !== null || about || share !== null || newFolder || creatingBucket || rename !== null || uploadOpen;

  const failed = (e: unknown, fallback: string) => {
    if (isSessionExpired(e)) onSessionExpired();
    else toast(failureToast(failureText(e, fallback), needsSignIn(e) ? { label: 'Sign In…', onAction: onSignIn } : undefined));
  };

  // ── Uploads into the folder on screen ──
  const uploadLimits = useUploadLimits(bucket, checkUploadLimits && uploadHere, uploadHere);
  const uploadFlow = useUploadFlow({
    uploads,
    bucket,
    prefix,
    limits: uploadLimits,
    canList: caps.canListObject,
    canRead: caps.canReadObject,
    question,
    failed,
    told: (title) => toast({ title }),
  });
  useUploadsArrived((b, p) => {
    if (b === bucket && p === prefix) s3.mutate();
  });
  const pickFiles = () => setUploadOpen(true);
  const demo = useDemoData(bucket, () => s3.mutate());
  // Files dragged over the window: the content area takes the drop; anywhere else the browser must not open the file.
  const [dragging, setDragging] = useState(false);
  const startUpload = uploadFlow.start;
  const refuse = uploads?.refuse;
  useEffect(() => {
    const hasFiles = (e: DragEvent) => e.dataTransfer?.types.includes('Files') ?? false;
    const onList = (t: EventTarget | null) => uploadHere && t instanceof Node && bodyRef.current?.contains(t) === true;
    let depth = 0;
    const enter = (e: DragEvent) => {
      if (!hasFiles(e)) return;
      depth += 1;
      if (uploadHere) setDragging(true);
    };
    const leave = (e: DragEvent) => {
      if (!hasFiles(e)) return;
      depth = Math.max(0, depth - 1);
      if (depth === 0) setDragging(false);
    };
    const over = (e: DragEvent) => {
      if (!hasFiles(e)) return;
      e.preventDefault();
      if (e.dataTransfer) e.dataTransfer.dropEffect = onList(e.target) ? 'copy' : 'none';
    };
    const drop = (e: DragEvent) => {
      if (!hasFiles(e)) return;
      e.preventDefault();
      depth = 0;
      setDragging(false);
      if (!onList(e.target) || !e.dataTransfer) return;
      // The toast goes when the batch toast comes: the Uploads list keeps each empty folder as a refused row.
      const left = (paths: string[]) => {
        toast({ title: emptyDropMessage(paths).replace(/\.$/, '') });
        refuse?.(paths.map((path) => ({ id: `${Date.now()}-${path}`, path, reason: EMPTY_FOLDER_REASON, emptyFolder: true as const })));
      };
      void collectDroppedFiles(e.dataTransfer, (paths) => toast({ title: skippedDropMessage(paths).replace(/\.$/, '') }), left).then(startUpload);
    };
    window.addEventListener('dragenter', enter);
    window.addEventListener('dragleave', leave);
    window.addEventListener('dragover', over);
    window.addEventListener('drop', drop);
    return () => {
      window.removeEventListener('dragenter', enter);
      window.removeEventListener('dragleave', leave);
      window.removeEventListener('dragover', over);
      window.removeEventListener('drop', drop);
    };
  }, [uploadHere, startUpload, toast, refuse]);

  // Objects of one page go with Undo and no question; a folder or a larger delete asks first.
  const selected = splitRowKeys(s3.selectedKeys);
  const deleteWithUndo = undoable(selected.prefixes.length, selected.keys.length);
  // The version the listing shows: the server deletes a key only while it is still that version.
  const targetOf = (key: string) => {
    const o = s3.objects.find((x) => x.key === key);
    return { key, etag: o?.etag || undefined, lastModified: o?.lastModified || undefined };
  };
  const runDelete = async () => {
    if (deleteWithUndo) {
      const targets = selected.keys.map(targetOf);
      if (openKey !== null && selected.keys.includes(openKey)) s3.closeInspector();
      s3.clearSelection();
      await delayed.start(bucket, targets);
      return;
    }
    try {
      const outcome = await s3.bulkDelete(async (plan) => {
        const d = bulkDeleteDialog(plan);
        return (await question({ title: d.title, body: [d.body], actionLabel: d.actionLabel, destructive: true, target: deleteTarget([...s3.selectedKeys].map(parseRowKey), bucket) })) === 'action';
      });
      const shown = deleteJobMessage(outcome);
      if (shown) toast({ title: shown.text });
    } catch (e) {
      failed(e, 'The delete failed');
    }
  };
  const resolveConflicts: ConflictResolver = async (c) => {
    const words = conflictConfirm(c, true);
    const choice = await question({ title: words.title, body: words.body, actionLabel: OVERWRITE_ANSWERS.replace, destructive: true, target: { kind: 'Destination', name: c.destBucket }, safeLabel: OVERWRITE_ANSWERS.skip });
    return choice === 'action' ? 'overwrite' : choice === 'safe' ? 'skip' : 'cancel';
  };
  // Null when the dialog can close; else the reason, which the dialog shows with the form kept.
  const runTransfer = async (action: 'copy' | 'move', destBucket: string, destPrefix: string): Promise<string | null> => {
    try {
      const outcome = await (action === 'copy' ? s3.bulkCopy : s3.bulkMove)(destBucket, destPrefix, resolveConflicts);
      setTransfer(null);
      toast(transferToast(outcome, destBucket === bucket && destPrefix === prefix ? null : () => navigate(href({ bucket: destBucket, prefix: destPrefix }))));
      return null;
    } catch (e) {
      if (!isSessionExpired(e) && !needsSignIn(e)) return failureText(e, `The ${action} failed`);
      setTransfer(null);
      failed(e, `The ${action} failed`);
      return null;
    }
  };
  useEffect(() => {
    if (!queued) return;
    setQueued(null);
    void runTransfer(queued.action, queued.bucket, queued.prefix).then(queued.done);
    // eslint-disable-next-line react-hooks/exhaustive-deps -- runs once per queued transfer, with this render's selection
  }, [queued]);
  const confirmTransfer = (destBucket: string, destPrefix: string): Promise<string | null> => {
    if (!transfer) return Promise.resolve(null);
    if (transfer.row === undefined) return runTransfer(transfer.action, destBucket, destPrefix);
    // The run reads the selection of the next render, so select the row first.
    s3.clearSelection();
    s3.toggleKey(transfer.row);
    const { action } = transfer;
    return new Promise((done) => setQueued({ action, bucket: destBucket, prefix: destPrefix, done }));
  };
  const cancelTransfer = () => {
    // A row run that failed leaves its row selected; the user did not select it.
    if (transfer?.row !== undefined && s3.selectedKeys.size === 1 && s3.selectedKeys.has(transfer.row)) s3.clearSelection();
    setTransfer(null);
  };
  const runZip = async () => {
    try {
      await s3.downloadZip();
    } catch (e) {
      failed(e, 'The download failed');
    }
  };
  const deleteOne = (key: string) => {
    if (openKey === key) s3.closeInspector();
    void delayed.start(bucket, [targetOf(key)]);
  };

  // ── Keyboard: arrows move a cursor (the classic browser's keys), Esc leaves one layer ──
  const nav = useBrowserKeyboardNav({
    folders: s3.folders,
    objects,
    prefix,
    navigate: s3.navigate,
    openInspector: s3.openInspector,
    enabled: !s3.bulkRunning && !dialogOpen && !drawerOpen && !find.open,
    selection: { checked: s3.selectedKeys, toggle: s3.toggleKey },
  });
  const { setRowOrder, cursorKey } = nav;
  // A long folder draws a page of rows at a time; selection and keyboard still walk every row.
  const [pages, setPages] = useState(1);
  useEffect(() => setPages(1), [bucket, prefix, q, sort.column, sort.order]);
  const drawn = drawnRows(rows.length, pages, cursorKey ? rows.findIndex((r) => r.rowKey === cursorKey) : -1);
  const paging = pagingNote(drawn, rows.length);
  useEffect(() => setRowOrder(rows.map((r) => r.rowKey)), [rows, setRowOrder]);
  useEffect(() => {
    if (!cursorKey) return;
    const row = document.querySelector(`[data-row-key="${CSS.escape(cursorKey)}"]`);
    if (row && !row.contains(document.activeElement)) row.querySelector<HTMLElement>('.next-name')?.focus();
  }, [cursorKey]);
  // The link that held focus leaves when the first row is checked: the cursor row takes it back.
  useEffect(() => {
    if (!cursorKey || (document.activeElement && document.activeElement !== document.body)) return;
    document.querySelector(`[data-row-key="${CSS.escape(cursorKey)}"]`)?.querySelector<HTMLElement>('.next-name')?.focus();
  }, [selectionMode, cursorKey]);
  const { clearSelection, closeInspector } = s3;
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (isTextEntry(e.target)) return;
      // A menu, a dialog or an AntD layer handles its own Esc.
      if (document.querySelector('.kit-popover, .kit-scrim, .ant-modal-root .ant-modal') !== null) return;
      if (selectionMode && isActionBarKey(e)) {
        const first = document.querySelector<HTMLElement>('.kit-actionbar button:not([disabled]):not([aria-disabled="true"])') ?? document.querySelector<HTMLElement>('.kit-actionbar button');
        if (first) {
          e.preventDefault();
          first.focus();
        }
        return;
      }
      if (e.key === '/' && folderActions && !e.metaKey && !e.ctrlKey && !e.altKey) {
        e.preventDefault();
        // The search view has its own field: `/` goes there.
        if (searchOpen) {
          document.querySelector<HTMLInputElement>('.next-search input')?.focus();
          return;
        }
        // Mounted and focused in this event, so a key typed at once is not lost.
        filterOpener.current = focusOpener();
        flushSync(() => setFilterOpen(true));
        filterInput.current?.focus();
        return;
      }
      if (e.key !== 'Escape') return;
      let handled = true;
      if (selectionMode) clearSelection();
      else if (drawerOpen) setDrawerOpen(false);
      else if (openKey) closeInspector();
      else handled = false;
      if (handled) {
        e.preventDefault();
        e.stopPropagation();
      }
    };
    window.addEventListener('keydown', onKey, true);
    return () => window.removeEventListener('keydown', onKey, true);
  }, [selectionMode, drawerOpen, openKey, clearSelection, closeInspector, folderActions, searchOpen]);

  // A new folder or bucket: the drawer closes and focus goes to the view.
  const place = `${bucket}\u0000${prefix}`;
  const lastPlace = useRef(place);
  useEffect(() => {
    if (lastPlace.current === place) return;
    const chosenForUser = lastPlace.current.startsWith('\u0000');
    lastPlace.current = place;
    setDrawerOpen(false);
    // The first bucket arrives on its own (a sign-in, a bare URL): focus stays where the arrival put it.
    if (!chosenForUser) mainRef.current?.focus();
  }, [place]);

  // A deleted row hands focus to its neighbour; selection mode gives it back to what started it.
  const keeper = useFocusKeeper(mainRef);
  // A renamed object: once the listing shows it, focus goes to its row menu.
  const renamedTo = useRef<string | null>(null);
  useEffect(() => {
    const key = renamedTo.current;
    if (!key) return;
    const menu = document.querySelector(`[data-row-key="${CSS.escape(objectRowKey(key))}"] .kit-btn--icon[aria-haspopup]`);
    if (menu instanceof HTMLElement) {
      renamedTo.current = null;
      menu.focus();
    }
  }, [rows]);
  const selectionOpener = useRef<HTMLElement | null>(null);
  const wasSelecting = useRef(false);
  useEffect(() => {
    if (selectionMode === wasSelecting.current) return;
    wasSelecting.current = selectionMode;
    if (selectionMode) selectionOpener.current = focusOpener();
    else
      returnFocus(selectionOpener.current, () => {
        if (!keeper.rescue()) mainRef.current?.focus();
        return true;
      });
  }, [selectionMode, keeper]);

  // The row that takes focus (Tab, click) is the cursor row: one active row for the arrows and Space.
  const onTableFocus = (e: ReactFocusEvent) => {
    const key = (e.target as HTMLElement).closest('[data-row-key]')?.getAttribute('data-row-key');
    const row = key ? rows.find((r) => r.rowKey === key) : undefined;
    if (row) nav.setCursorKey(row.rowKey);
  };
  const onTableKeyDown = (e: ReactKeyboardEvent) => {
    if (isCommandCombo(e) && e.key.toLowerCase() === 'a' && !isTextEntry(e.target)) {
      e.preventDefault();
      if (!allSelected) s3.toggleAll();
    }
  };

  // ── Table ──
  const nameOf = (r: BrowserRow) => showText(r._isFolder ? r.name.replace(/\/$/, '') : r.name);
  // A phone drops the Stored As column: the marker (Delta, Original) moves under the name.
  const withStoredMarker = (name: ReactNode, r: BrowserRow) => {
    const marker = phone && !r._isFolder && r.storageType ? storageChip(r.storageType).label : null;
    return marker ? (
      <span className="next-marked">
        {name}
        <span className="next-quiet next-caption">{marker}</span>
      </span>
    ) : (
      name
    );
  };
  const transferEntries = (row: RowKey): MenuEntry[] => {
    const can = caps.why.transferOne(row);
    return [
      { id: 'copy-to', label: 'Copy To…', disabledReason: can.copy ?? undefined, onAction: () => setTransfer({ action: 'copy', row }) },
      { id: 'move-to', label: 'Move To…', disabledReason: can.move ?? undefined, onAction: () => setTransfer({ action: 'move', row }) },
    ];
  };
  const rowMenu = (r: BrowserRow): MenuEntry[][] =>
    r._isFolder
      ? [
          [
            { id: 'open', label: 'Open', href: folderHref(r.prefix) },
            { id: 'path', label: 'Copy Path', onAction: () => void copy(r.prefix, 'Path copied') },
            { id: 'select', label: 'Select', onAction: () => s3.toggleKey(r.rowKey) },
          ],
          transferEntries(r.rowKey),
        ]
      : [
          [
            { id: 'details', label: 'Show Details', href: objectHref(r.key) },
            { id: 'download', label: 'Download', disabledReason: caps.why.readFolder ?? undefined, onAction: () => void download(r.key, bucket) },
            { id: 'share', label: 'Share…', disabledReason: caps.why.readFolder ?? undefined, onAction: () => setShare(r.key) },
            { id: 'path', label: 'Copy Path', onAction: () => void copy(r.key, 'Path copied') },
            { id: 'select', label: 'Select', onAction: () => s3.toggleKey(r.rowKey) },
          ],
          [{ id: 'rename', label: 'Rename…', disabledReason: caps.why.transferOne(r.rowKey).move ?? undefined, onAction: () => setRename(r.key) }, ...transferEntries(r.rowKey)],
          [{ id: 'delete', label: 'Delete', disabledReason: caps.why.deleteObject(r.key) ?? undefined, onAction: () => deleteOne(r.key) }],
        ];

  const columns: Column<BrowserRow, SortColumn | 'select' | 'stored' | 'menu'>[] = [
    {
      id: 'select',
      label: 'Select',
      control: true,
      header: (
        <Checkbox
          aria-label="Select all"
          isSelected={allSelected}
          isIndeterminate={s3.selectedKeys.size > 0 && !allSelected}
          isDisabled={rows.length === 0}
          onChange={() => s3.toggleAll()}
        />
      ),
      render: (r) => (
        <Checkbox aria-label={`Select ${nameOf(r)}`} isSelected={s3.selectedKeys.has(r.rowKey)} onChange={() => s3.toggleKey(r.rowKey)} />
      ),
    },
    {
      id: 'name',
      label: 'Name',
      sortable: true,
      grow: true,
      render: (r) =>
        selectionMode ? (
          withStoredMarker(
            <span className="next-name" tabIndex={-1}>
              <Icon name={r._isFolder ? 'folder' : 'file'} />
              <TruncatedName text={nameOf(r)} />
            </span>,
            r,
          )
        ) : (
          withStoredMarker(
            <Link
              className="next-name"
              href={r._isFolder ? folderHref(r.prefix) : objectHref(r.key)}
              routerOptions={r._isFolder ? undefined : { inspect: r.key }}
              aria-current={!r._isFolder && r.key === openKey ? 'true' : undefined}
            >
              <Icon name={r._isFolder ? 'folder' : 'file'} />
              <TruncatedName text={nameOf(r)} />
            </Link>,
            r,
          )
        ),
    },
    {
      id: 'size',
      label: 'Size',
      sortable: true,
      align: 'end',
      render: (r) => (r._isFolder ? NO_VALUE : formatBytes(r.size)),
    },
    ...(phone
      ? []
      : [
          {
            id: 'modified' as const,
            label: 'Modified',
            sortable: true,
            render: (r: BrowserRow) =>
              r._isFolder || !r.lastModified ? NO_VALUE : <RelativeTime at={r.lastModified} />,
          },
          {
            id: 'stored' as const,
            label: 'Stored As',
            render: (r: BrowserRow) => (r._isFolder ? NO_VALUE : <span className="next-quiet">{storageChip(r.storageType).label}</span>),
          },
        ]),
    {
      id: 'menu' as const,
      label: 'Actions',
      labelHidden: true,
      control: true,
      // Selection mode must not move the columns: the cell keeps the button's size.
      render: (r: BrowserRow) =>
        selectionMode ? <MenuGap /> : <MenuButton label={`${nameOf(r)} Menu`} icon="more" sections={rowMenu(r)} />,
    },
  ];

  const onSort = (next: TableSort<SortColumn | 'select' | 'stored' | 'menu'>) => {
    if (next.column === 'select' || next.column === 'stored' || next.column === 'menu') return;
    navigate(withObjectsSort(window.location.pathname + window.location.search, { column: next.column, order: next.order }), { replace: true });
  };

  const listFailure = s3.error
    ? [failureText(s3.error, 'The listing failed.'), MISSING_ON_BACKEND_RE.test(String((s3.error as { message?: unknown }).message ?? s3.error)) ? MISSING_ON_BACKEND_HINT : '']
        .filter(Boolean)
        .join(' ')
    : '';
  // A folder that an upload is creating is not empty: its files are on their way.
  const incoming = uploads ? runningInto(uploads.queue, bucket, prefix) : 0;
  // A folder made with New Folder… holds its marker: it exists, so it is an Empty Folder, not a typo.
  const emptyFolder =
    !caps.canListFolder
      ? { title: 'You Cannot List This Folder', description: cannotListHint(bucket, prefix) }
      : !q && !s3.showHidden && s3.allFolders.length > 0
      ? { title: 'Only System Files', description: onlyHiddenHint('folder') }
      : prefix && !s3.folderMarked
        ? { title: 'Nothing Is Stored Here', description: nothingStoredHint(bucket, prefix, uploadHere) }
        : { title: prefix ? 'Empty Folder' : 'Empty Bucket', description: uploadHere ? 'Upload files to add them here' : undefined };

  // ── Content of the main view ──
  let content;
  if (signInNeeded)
    content = (
      <Placeholder
        icon="lock"
        title="Sign In to See Objects"
        description={signInText(s3.error ?? bucketsError, getCredentials().accessKeyId, identity?.mode)}
        action={signInButton}
      />
    );
  else if (buckets === null && bucketsError && !bucket)
    content = (
      <Placeholder icon="warning" title="Buckets Cannot Be Listed" description={bucketsError} action={bucketsNoKeys ? undefined : <Button variant="pill" onPress={reloadBuckets}>Retry</Button>} />
    );
  else if (buckets === null && !bucketsError) content = <LoadingState label="Listing buckets" />;
  else if (buckets !== null && buckets.length === 0)
    content = (
      <Placeholder
        icon="empty"
        title="No Buckets"
        description={caps.canCreateBucket ? 'Create a bucket in Settings to store objects' : NO_BUCKET_VISIBLE_HINT}
        action={
          caps.canCreateBucket ? (
            <>
              <Link className="kit-btn kit-btn--pill" href={settingsHref({ page: 'buckets' })}>
                Open Bucket Settings
              </Link>
              {/* A fresh proxy: the wizard sets the backend, the admin and a bucket in one go. */}
              {caps.canAdmin && (
                <Link className="kit-btn kit-btn--normal" href={settingsHref({ page: 'setup' })}>
                  Run the Setup Wizard
                </Link>
              )}
            </>
          ) : undefined
        }
      />
    );
  else if (bucketMissing && availability.state === 'unavailable')
    content = (
      <Placeholder
        icon="warning"
        title="Backend Does Not Answer"
        description={`The storage backend of “${bucket}” is not available now. The bucket and its objects are not lost${availability.checkedAt && !availability.busy ? `. Checked at ${formatClockShort(availability.checkedAt)}` : ''}`}
        action={<Button variant="pill" isPending={availability.busy} onPress={availability.recheck}>{availability.busy ? 'Checking…' : 'Try Again'}</Button>}
      />
    );
  else if (bucketMissing && availability.state === 'checking') content = <LoadingState label="Checking bucket" />;
  else if (bucketMissing)
    content = (
      <Placeholder
        icon="warning"
        title={`No Bucket Named “${bucket}”`}
        description={narrowShell ? 'It does not exist, or this account cannot see it' : 'It does not exist, or this account cannot see it. The sidebar lists the buckets'}
        action={narrowShell ? <Button variant="pill" onPress={() => setDrawerOpen(true)}>Show Buckets</Button> : undefined}
      />
    );
  else if (identity === null) content = <LoadingState label="Listing objects" />;
  else if (s3.error && !s3.loading)
    content = (
      <Placeholder
        icon="warning"
        title="Objects Cannot Be Listed"
        description={listFailure}
        action={isNoS3Keys(s3.error) ? undefined : <Button variant="pill" onPress={() => s3.mutate()}>Retry</Button>}
      />
    );
  else if (s3.loading && rows.length === 0) content = <LoadingState label="Listing objects" />;
  else if (rows.length === 0 && q)
    content = (
      <Placeholder
        icon="search"
        title={note?.kind === 'none-partial' ? note.title : 'No Results Found'}
        description={note?.text}
        action={<Button variant="pill" onPress={() => s3.setSearchQuery('')}>Clear Filter</Button>}
      />
    );
  else if (rows.length === 0 && incoming > 0)
    content = <Placeholder icon="upload" title={`Uploading ${quantity(incoming, 'File')} Here`} description="The files appear in the list when their upload ends" />;
  else if (rows.length === 0)
    content = (
      <Placeholder
        icon="folder"
        title={emptyFolder.title}
        description={emptyFolder.description}
        action={
          uploadHere ? (
            <>
              <Button variant="pill" onPress={pickFiles}>
                Upload Files…
              </Button>
              {/* Fixture objects inside a real bucket: an administrator's extra, last. */}
              {!prefix && caps.canAdmin && (
                <Button variant="normal" isDisabled={demo.generating} onPress={() => void demo.generate()}>
                  {demo.progress || `Add Demo Data to ${bucket}`}
                </Button>
              )}
            </>
          ) : undefined
        }
      />
    );
  else
    content = (
      <div onKeyDown={onTableKeyDown} onFocus={onTableFocus}>
        <DataTable
          label={prefix ? `Objects in ${prefix}` : `Objects in ${bucket}`}
          columns={columns}
          rows={drawn < rows.length ? rows.slice(0, drawn) : rows}
          rowKey={(r) => r.rowKey}
          sort={sort}
          onSort={onSort}
          rowProps={(r) => ({
            'data-row-key': r.rowKey,
            'data-selected': s3.selectedKeys.has(r.rowKey) || undefined,
            'data-current': (!r._isFolder && r.key === openKey) || undefined,
            'data-cursor': cursorKey === r.rowKey || undefined,
            onClick: selectionMode
              ? (e) => {
                  if (!(e.target as HTMLElement).closest('.kit-checkbox')) s3.toggleKey(r.rowKey);
                }
              : undefined,
          }) as React.HTMLAttributes<HTMLTableRowElement>}
        />
        {paging && (
          <div className="next-paging">
            <p className="next-caption">{paging}</p>
            <Button variant="normal" onPress={() => setPages((n) => n + 1)}>{`Show ${Math.min(ROWS_PER_PAGE, rows.length - drawn)} More`}</Button>
          </div>
        )}
        {note && <p className="next-caption">{note.text}</p>}
      </div>
    );

  const crumbs = bucket ? [{ label: bucket, href: folderHref('') }, ...prefixSegments(prefix).map((s) => ({ label: s.label, href: folderHref(s.prefix) }))] : [];
  // Dashboard and Settings are admin screens, as in the main menu.
  const objectsView = href({ bucket, prefix });
  const views: SwitcherView[] = caps.canAdmin ? switcherViews(objectsView, SETTINGS_HOME) : [{ id: 'objects', label: 'Objects', icon: 'objects', href: objectsView }];
  const switcher = views.length > 1;
  // With no view switcher the title names the bucket: at its root the path bar would only repeat it.
  const titleIsBucket = phone || !switcher;
  // No bucket to list and nothing to add: the sidebar (and its drawer button) would be an empty column.
  const sideEmpty = buckets !== null && buckets.length === 0 && !bucketsError && !caps.canCreateBucket;
  const openGoTo = useOpenGoTo();
  const mainMenu = useMainMenu({
    toClassic: () => navigate(toBrowseUrl(window.location.pathname + window.location.search)),
    onLogout,
    items: [
      ...(caps.canAdmin ? [{ id: 'settings', label: 'Settings', href: SETTINGS_HOME }] : []),
      { id: 'goto', label: 'Go To…', onAction: openGoTo },
      { id: 'shortcuts', label: 'Keyboard Shortcuts', onAction: onShowShortcuts },
      { id: 'help', label: 'Help', href: docHref() },
      { id: 'about', label: 'About DeltaGlider Proxy', onAction: () => setAbout(true) },
    ],
  });
  const folderMenu: MenuEntry[][] = [
    [
      { id: 'new-folder', label: 'New Folder…', disabledReason: caps.why.writeFolder ?? undefined, onAction: () => setNewFolder(true) },
      { id: 'search', label: 'Search Bucket…', disabledReason: caps.why.search ?? undefined, onAction: () => navigate(withSearchView(href({ bucket, prefix }), '')) },
      { id: 'refresh', label: 'Refresh', onAction: () => s3.mutate() },
      ...(adminSession ? [{ id: 'rescan', label: rescanning ? 'Scanning Bucket…' : 'Rescan Bucket', disabledReason: !bucket ? 'Open a bucket first' : rescanning ? 'A scan is running' : undefined, onAction: () => rescan.replace([bucket]) }] : []),
      { id: 'path', label: 'Copy Folder Path', disabledReason: bucket ? undefined : 'Open a bucket first', onAction: () => void copy(`${bucket}/${prefix}`, 'Path copied') },
    ],
    [{ id: 'hidden', label: 'Show System Files', checked: s3.showHidden, onAction: () => s3.setShowHidden(!s3.showHidden) }],
  ];

  const sidebar = (
    <SidebarTree
      label="Buckets"
      groups={groups}
      current={bucket || null}
      before={
        (buckets?.length ?? 0) >= BUCKET_FILTER_MIN ? (
          <div className="next-filter next-filter--side" role="search" aria-label="Filter buckets">
            <Icon name="search" />
            <input
              type="search"
              data-focus-ring="parent"
              aria-label="Filter buckets"
              placeholder="Filter buckets…"
              value={bucketFilter}
              onChange={(e) => setBucketFilter(e.target.value)}
            />
          </div>
        ) : undefined
      }
      after={
        <>
          {bucketsError && !signInNeeded && (
            <div className="next-side-error" role="alert">
              <span>{bucketsError}</span>
              {!bucketsNoKeys && <Button variant="flat" onPress={reloadBuckets}>Retry</Button>}
            </div>
          )}
          {caps.canCreateBucket && (
            <div className="next-side-new">
              <IconButton label="New Bucket" icon="add" text="New Bucket…" onPress={() => setCreatingBucket(true)} />
            </div>
          )}
        </>
      }
    />
  );

  // One banner slot: the state that matters most.
  const openBackend = buckets?.find((b) => b.name === bucket)?.backend?.backendName;
  const openDown = down.find((d) => d.name === openBackend);
  const storageCopy = storageStatus.data && isAdminStatus(storageStatus.data) ? storageBannerCopy(storageStatus.data) : null;
  const banner = objectsBanner({
    backendDown: openDown ? { backend: openDown.name, status: openDown.status } : null,
    storage: storageCopy && { text: storageCopy.text, paused: storageCopy.tone === 'ACCENT_RED' },
    writesBlocked,
    runningJobs,
  });
  const bannerDismissal = useBannerDismissal();
  const bannerShown = banner && !(banner.dismissible && bannerDismissal.dismissed === banner.text);
  const savings = signInNeeded || s3.error ? null : savingsCaption(s3.deltaSummary ?? null, prefix, s3.unfiltered.folders.length > 0 || s3.isTruncated);
  // The whole bucket, from its running counter (admin sessions): the folder lines above count one folder.
  const bucketTotal = adminSession && bucket && !signInNeeded && !s3.error ? bucketTotalCaption(counterOf(counters[bucket]), bucketPolicyFor(adminConfig.data, bucket)?.quota_bytes) : null;

  const progress = s3.bulkProgress && s3.bulkProgress.phase !== 'confirming' ? s3.bulkProgress : null;
  const percent = progress ? bulkProgressPercent(progress) : null;
  const barNote = barReasons([['Download', caps.why.bulk.zip], ['Copy To', caps.why.bulk.copy], ['Move To', caps.why.bulk.move], ['Delete', caps.why.bulk.delete]]);

  return (
    <RouterProvider navigate={routerNavigate}>
      <div className="next-app">
        <a href="#objects-main" className="sr-only sr-only-focusable">Skip to Objects</a>
        {selectionMode ? (
          <TopBar
            mode="selection"
            start={<Button variant="flat" onPress={clearSelection} isDisabled={s3.bulkRunning}>Cancel</Button>}
            center={<span className="kit-topbar__title" aria-live="polite">{selectedTitle(s3.selectedKeys.size)}</span>}
            end={
              <Button variant="flat" onPress={() => s3.toggleAll()} isDisabled={s3.bulkRunning}>
                {allSelected ? 'Select None' : 'Select All'}
              </Button>
            }
          />
        ) : (
          <TopBar
            start={
              <>
                {narrowShell && !sideEmpty && <DrawerToggle label="Buckets" isOpen={drawerOpen} onPress={() => setDrawerOpen(true)} />}
                {uploadHere && <IconButton label="Upload Files to This Folder" icon="upload" text="Upload…" textHidden={phone} onPress={pickFiles} />}
              </>
            }
            center={titleIsBucket ? <TruncatedName className="kit-topbar__title" text={bucket || 'Objects'} /> : <ViewSwitcher views={views} current="objects" />}
            end={
              <>
                {folderActions && (
                  <>
                    <IconButton label="Filter Objects" icon="search" shortcut="/" onPress={() => {
                      filterOpener.current = focusOpener();
                      flushSync(() => setFilterOpen((o) => !o));
                      filterInput.current?.focus();
                    }} />
                    <MenuButton label="Folder Menu" icon="more" sections={folderMenu} />
                  </>
                )}
                <MenuButton label="Main Menu" icon="menu" sections={mainMenu} />
              </>
            }
          />
        )}
        {banner && bannerShown && (
          <Banner
            urgent={banner.urgent}
            onDismiss={banner.dismissible ? () => bannerDismissal.dismiss(banner.text) : undefined}
            action={
              banner.action === 'backends' ? (
                <Link className="kit-btn kit-btn--flat" href={BACKENDS}>Open Backends</Link>
              ) : banner.action === 'storage' ? (
                <Link className="kit-btn kit-btn--flat" href={STORAGE_SETTINGS}>Open Storage</Link>
              ) : undefined
            }
          >
            {banner.text}
          </Banner>
        )}
        <NextProxyDownNotice />
        <div className="next-body" ref={bodyRef}>
          {!narrowShell && !sideEmpty && <div className="next-side">{sidebar}</div>}
          {narrowShell && !sideEmpty && drawerOpen && <Drawer onClose={closeDrawer}>{sidebar}</Drawer>}
          <main id="objects-main" ref={mainRef} tabIndex={-1} className="next-main" data-pane={s3.inspectorObject && !selectionMode && mode === 'overlay' ? 'overlay' : undefined}>
            <h1 className="kit-sr-only">{pageHeading('browser', bucket, { folder: prefix })}</h1>
            {(filterOpen || q) && !searchOpen && (
              <div className="next-filter" role="search" aria-label="Filter this folder">
                <Icon name="search" />
                <input
                  ref={filterInput}
                  type="search"
                  data-focus-ring="parent"
                  aria-label="Filter objects in this folder"
                  placeholder="Filter this folder…"
                  value={q}
                  onChange={(e) => s3.setSearchQuery(e.target.value)}
                  onKeyDown={(e) => {
                    if (e.key === 'Escape') {
                      e.preventDefault();
                      s3.setSearchQuery('');
                      setFilterOpen(false);
                      returnFocus(filterOpener.current, () => {
                        mainRef.current?.focus();
                        return true;
                      });
                    }
                  }}
                />
              </div>
            )}
            {filesOnlyKey !== undefined && <FilesOnlyTip userKey={filesOnlyKey} />}
            {rows.length > 0 && !s3.error && <CompressedNote objects={s3.objects} location={`${bucket}/${prefix}`} />}
            {crumbs.length > 0 && !bucketMissing && (
              <PathBar
                crumbs={titleIsBucket && !prefix ? [] : crumbs}
                max={phone ? 2 : 5}
                keepEnd={phone ? 1 : 2}
                caption={searchOpen ? [] : [(s3.loading && rows.length === 0) || s3.error || signInNeeded || !caps.canListFolder ? null : listingCaption(named.folders.length, objects, s3.isTruncated, filteredOf), savings, bucketTotal]}
              />
            )}
            {rescanning && <ScanningLine head={rescan.queue[0]} waiting={rescan.queue.length - 1} onStop={rescan.stop} />}
            {uploads && !searchOpen && <UploadList uploads={uploads} onRetry={uploadFlow.retry} />}
            {searchOpen ? (
              <SearchPanel
                key={`${bucket}\u0000${prefix}\u0000${find.q}`}
                bucket={bucket}
                prefix={prefix}
                q={find.q}
                onSubmitText={(text) => {
                  requestSearchStart(bucket, prefix, text);
                  navigate(withSearchView(href({ bucket, prefix }), text));
                }}
                objectHref={(key) => href({ bucket, prefix: folderOf(key), object: key })}
                onClose={() => {
                  navigate(href({ bucket, prefix }));
                  mainRef.current?.focus();
                }}
                onSessionExpired={onSessionExpired}
              />
            ) : (
              content
            )}
          </main>
          {s3.inspectorObject && !selectionMode && (
            <DetailsPane bucket={bucket} key={s3.inspectorObject.key} object={s3.inspectorObject} mode={mode} onClose={closeInspector} canRead={caps.canReadInspected} canList={caps.canListObject(s3.inspectorObject.key)} onShare={() => setShare(s3.inspectorObject!.key)} deleteBlock={caps.why.deleteObject(s3.inspectorObject.key)} config={adminConfig.data} onDelete={() => deleteOne(s3.inspectorObject!.key)} />
          )}
          {dragging && (
            <div className="next-drop" aria-hidden="true">
              <Icon name="upload" />
              <span>{`Drop Files to Upload Them to ${prefix ? prefix.replace(/\/$/, '').split('/').pop() : bucket}`}</span>
            </div>
          )}
        </div>
        {selectionMode && (
          <ActionBar label="Actions for Selection">
            {progress ? (
              <>
                <span className="next-progress-text" role="status">{bulkProgressText(progress)}</span>
                <progress className="next-progress" aria-label={`${progress.action} progress`} max={100} value={percent ?? undefined} />
                <Button onPress={() => s3.cancelBulk()} isDisabled={progress.stopping}>Stop</Button>
              </>
            ) : (
              <>
                <Button isDisabled={!caps.bulk.zip} reason={caps.why.bulk.zip} onPress={() => void runZip()}>Download</Button>
                <Button isDisabled={!caps.bulk.copy} reason={caps.why.bulk.copy} onPress={() => setTransfer({ action: 'copy' })}>Copy To…</Button>
                <Button isDisabled={!caps.bulk.move} reason={caps.why.bulk.move} onPress={() => setTransfer({ action: 'move' })}>Move To…</Button>
                <Button variant="destructive" isDisabled={!caps.bulk.delete} reason={caps.why.bulk.delete} onPress={() => void runDelete()}>{deleteWithUndo ? 'Delete' : 'Delete…'}</Button>
              </>
            )}
          </ActionBar>
        )}
        {selectionMode && !progress && barNote && <p className="next-caption next-caption--bar">{barNote}</p>}
        {phone && switcher && !selectionMode && <ViewSwitcher views={views} current="objects" placement="bottom" />}
      </div>

      {ask && (
        <Dialog
          isOpen
          title={ask.title}
          actionLabel={ask.actionLabel}
          {...(ask.destructive ? { destructive: true as const, target: ask.target } : { target: ask.target })}
          safe={ask.safeLabel ? { label: ask.safeLabel, onAction: () => answer('safe') } : undefined}
          onCancel={() => answer('cancel')}
          busyLabel={ask.busyLabel}
          onAction={() => {
            const work = ask.work;
            if (!work) return answer('action');
            return work().then((message) => {
              if (!message) answer('action');
              return message;
            });
          }}
        >
          {ask.body.map((p) => <p key={p}>{p}</p>)}
        </Dialog>
      )}
      {transfer && (
        <TransferDialog
          action={transfer.action}
          selection={selectionCount(transfer.row === undefined ? s3.selectedKeys : [transfer.row])}
          selectionKeys={transfer.row === undefined ? s3.selectedKeys : [transfer.row]}
          buckets={(buckets ?? []).map((b) => b.name)}
          bucket={bucket}
          prefix={prefix}
          progress={progress && progress.action === transfer.action ? bulkProgressText(progress) : undefined}
          onCancel={cancelTransfer}
          onStop={() => s3.cancelBulk()}
          onConfirm={confirmTransfer}
        />
      )}
      {uploadOpen && uploadHere && (
        <UploadDialog
          bucket={bucket}
          folder={prefix}
          limits={uploadLimits}
          canWriteAt={caps.canWriteAt}
          onClose={() => setUploadOpen(false)}
          onUpload={async (files, folder) => {
            if (await uploadFlow.start(files, folder)) setUploadOpen(false);
          }}
        />
      )}
      {share !== null && (
        <ShareDialog
          bucket={bucket}
          objectKey={share}
          onClose={() => setShare(null)}
          onCopied={(expiry) => {
            setShare(null);
            toast({ title: `Link copied, it works until ${expiry}` });
          }}
        />
      )}
      {creatingBucket && <NewBucketFlow navigate={navigate} onClose={() => setCreatingBucket(false)} onSessionExpired={onSessionExpired} />}
      {newFolder && (
        <NewFolderDialog
          bucket={bucket}
          prefix={prefix}
          folders={s3.folders}
          onClose={() => setNewFolder(false)}
          onFailure={(e) => {
            if (!isSessionExpired(e) && !needsSignIn(e)) return false;
            setNewFolder(false);
            failed(e, 'The proxy did not create the folder');
            return true;
          }}
          onCreated={(folder, name) => {
            setNewFolder(false);
            s3.mutate();
            navigate(href({ bucket, prefix: folder }));
            toast({ title: `Folder “${name}” created` });
          }}
        />
      )}
      {rename !== null && (
        <RenameDialog
          bucket={bucket}
          objectKey={rename}
          canList={caps.canListObject}
          canRead={caps.canReadObject}
          onClose={() => setRename(null)}
          onFailure={(e) => {
            if (!isSessionExpired(e) && !needsSignIn(e)) return false;
            setRename(null);
            failed(e, 'The object was not renamed');
            return true;
          }}
          onRenamed={(newKey, name) => {
            setRename(null);
            if (openKey === rename) s3.closeInspector();
            s3.mutate();
            toast({ title: `Renamed to “${name}”` });
            renamedTo.current = newKey;
          }}
        />
      )}
      <Dialog isOpen={about} onCancel={() => setAbout(false)} title="DeltaGlider Proxy">
        <p>{identity?.version ? `Version ${identity.version}` : 'Version not known'}</p>
        <p>S3-compatible storage with delta compression</p>
      </Dialog>
    </RouterProvider>
  );
}

/** The quiet end of a bucket row: its saving, a globe when anonymous clients read it and a padlock when it encrypts. */
function bucketMeta(saving: string | null, encrypted: boolean, anonymous: PublicScope | null) {
  if (!saving && !encrypted && !anonymous) return undefined;
  return (
    <>
      {saving}
      {anonymous && (
        <>
          <Icon name="globe" />
          <span className="kit-sr-only" title={publicScopeText(anonymous)}>{anonymous.whole ? 'Public' : 'Partly public'}</span>
        </>
      )}
      {encrypted && (
        <>
          <Icon name="lock" />
          <span className="kit-sr-only">Encrypted</span>
        </>
      )}
    </>
  );
}
