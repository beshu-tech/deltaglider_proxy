import { useState, useEffect, useCallback, useMemo } from 'react';
import { Drawer } from 'antd';
import { Alert } from './Alert';
import { MenuOutlined } from '@ant-design/icons';
import { THEME_STYLES, useColors, useTheme } from '../ThemeContext';
import { AppstoreOutlined, BgColorsOutlined } from '@ant-design/icons';
import { NEXT_INTERFACE_LABEL } from '../nextSwitch';
import { useIsNarrow } from '../useIsNarrow';
import { BREAKPOINT } from './shared-styles';
import FullScreenHeader from './FullScreenHeader';
import AdminSidebar from './AdminSidebar';
import StorageBanner from './StorageBanner';
import { ADMIN_IA } from './adminNavigation';
import { findEntry } from '../adminNavTree';
import ReloginModal from './ReloginModal';
import AdminNotFound from './admin/AdminNotFound';
import CommandPalette, {
  FileTextOutlined as PaletteFileTextOutlined,
  ImportOutlined as PaletteImportOutlined,
  RocketOutlined,
  LogoutOutlined,
  QuestionCircleOutlined,
} from './CommandPalette';
import { useNavigation } from '../NavigationContext';
import { isUnknownAdminPath, nearestAdminPath, resolveAdminPath as remapAdminPath } from '../adminPathRemap';
import { buildViewUrl, parseAdminQuery } from '../urlState';
import { useOverlayClose } from '../hooks/useOverlayClose';
import { useBackupImportExport } from '../hooks/useBackupImportExport';
import { YamlImportExportModal } from './YamlImportExportModal';
import { FullIamYamlModal } from './FullIamYamlModal';
import { useDirtyGlobalIndicators, requestApplyFirst } from '../useDirtySection';
import { useAdminConfig } from '../queries/config';
import { AdminRouteContent, type AdminRouteContext } from './admin/adminRoutes';
import { AdminGateScreen } from './admin/AdminGateScreen';
import { focusDrawerStart } from '../kit/focus';
import { useAdminGate } from './admin/useAdminGate';
import RestoreBackupModal from './admin/RestoreBackupModal';
import { DECLARATIVE_IMPORT_BLOCKED } from '../iamImportSummary';
import { configFileNote } from '../configFileNote';
import IconButton from './IconButton';

/**
 * Resolve an incoming `subPath` to a canonical leaf of the 7-group IA.
 * The exhaustive old→new table lives in `adminPathRemap.ts` (regression-
 * tested); membership in the live IA is the passthrough test.
 */
const isLeaf = (p: string) => Boolean(findEntry(ADMIN_IA, p));
function resolveAdminPath(subPath: string): string {
  return remapAdminPath(subPath, isLeaf);
}
const ADMIN_LEAVES = ADMIN_IA.flatMap((g) => g.entries.flatMap((e) => [e.path, ...(e.children ?? []).map((c) => c.path)]));

interface AdminPageProps {
  onBack: () => void;
  onSessionExpired?: () => void;
  subPath?: string;
  /** Raw query string (with leading `?`) for admin deep-links (?job=…&tab=…). */
  search?: string;
  accountMenu?: React.ReactNode;
  canAdmin?: boolean;
  /** Open the app-wide keyboard-shortcuts modal (owned by App). */
  onShowShortcuts: () => void;
  /** Running proxy version from whoami (App owns identity). */
  proxyVersion?: string;
  /** Move to the new interface (⌘K entry next to the theme styles). */
  onSwitchToNext?: () => void;
}

export default function AdminPage({ onBack, onSessionExpired, subPath, search, accountMenu, canAdmin = false, onShowShortcuts, proxyVersion, onSwitchToNext }: AdminPageProps) {
  const colors = useColors();
  const { setStyle } = useTheme();
  const { navigate } = useNavigation();
  // Hook up the `● ` tab-title prefix + beforeunload guard for any
  // section with unsaved edits. Mounting at AdminPage is the single
  // sensible home; moving higher would fire the guard on non-admin
  // pages, moving lower would miss the case where the operator
  // navigates away from a dirty section.
  useDirtyGlobalIndicators();

  // Command palette (⌘K / Ctrl+K) — Wave 10 polish. Global keydown
  // listener only mounts while AdminPage is up so the shortcut doesn't
  // interfere with other views. The shortcuts-help modal (`?`) is now
  // owned by App (app-wide); AdminPage delegates via `onShowShortcuts`.
  const [paletteOpen, setPaletteOpen] = useState(false);

  // Mobile drawer (Wave 10.1 §10.4). Below 900px the persistent
  // 220px sidebar is replaced with an AntD Drawer that slides in
  // from the left. Hamburger trigger lives in the header extra
  // slot. Auto-closes on navigation (see navigateAdmin below).
  const isNarrow = useIsNarrow(BREAKPOINT.shell);
  const [mobileNavOpen, setMobileNavOpen] = useState(false);

  // Derive canonical admin path (§3.2). Legacy flat URLs (`users`,
  // `backends`, etc.) are mapped to the new hierarchy.
  const rawSubPath = (subPath || '').replace(/^\/+/, '').replace(/\/+$/, '');
  const adminPath = resolveAdminPath(subPath || '');
  // An unknown deep link: say so and link the nearest page, instead of the
  // dashboard under a URL that names something else.
  const unknownPath = isUnknownAdminPath(rawSubPath, isLeaf) ? rawSubPath : null;
  // The sidebar marks no entry while the not-found view shows: `adminPath`
  // falls back to the dashboard, which is not the page on screen.
  const sidebarPath = unknownPath ? '' : adminPath;
  // The per-leaf dirty/apply key for ⌘S dispatch (panels register under this,
  // not the coarse section).
  const activeApplyKeys = useMemo(() => applyKeysForPath(adminPath), [adminPath]);
  const navigateAdmin = useCallback(
    (path: string, query?: Record<string, string>) => {
      navigate(buildViewUrl('admin', path, query));
      // Close the mobile drawer (if open) on navigation. Harmless
      // no-op on wide viewports where the drawer is never shown.
      setMobileNavOpen(false);
    },
    [navigate]
  );

  // Canonicalise the URL bar on legacy-flat hits. When the operator
  // lands on `/_/admin/users` (a bookmarked v0.7.x URL), the content
  // already renders the Users panel because `resolveAdminPath` mapped
  // it — but the URL in the bar still reads `/_/admin/users`. Operators
  // pasting the URL elsewhere would still spread the legacy form.
  // `replaceState` silently upgrades the URL to the canonical
  // hierarchical form without adding a history entry. Browser back/
  // forward still works correctly.
  useEffect(() => {
    // Only canonicalise when the resolved path actually differs from
    // the raw sub-path (legacy hit). Skip on the landing page
    // (empty sub-path -> diagnostics/dashboard) — that's a fresh
    // navigation, not a legacy bookmark.
    if (rawSubPath && rawSubPath !== adminPath && !unknownPath) {
      // Preserve any query params (e.g. ?job=…&tab=…) that were present
      // on the legacy URL — the canonical path must not wipe them.
      const query = parseAdminQuery(search ?? window.location.search);
      navigate(buildViewUrl('admin', adminPath, Object.keys(query).length > 0 ? query : undefined), { replace: true });
    }
  }, [rawSubPath, adminPath, navigate, search, unknownPath]);

  const gate = useAdminGate('classic');
  const { authed } = gate;
  const [pendingGroupId, setPendingGroupId] = useState<number | null>(null);
  // The YAML modals are the URL's `?modal=yaml|iam` (+ `mode=export`), so a reload, a shared link and Forward reopen them.
  const overlayQuery = parseAdminQuery(search ?? '');
  const overlayMode = overlayQuery.mode === 'export' ? 'export' : 'import';
  // A closed dialog is hidden at once, before Back has changed the URL: its unsaved-input guard must not ask a second time.
  const [dismissed, setDismissed] = useState<string | null>(null);
  const yamlModalMode = overlayQuery.modal === 'yaml' && dismissed !== 'yaml' ? overlayMode : null;
  const iamYamlMode = overlayQuery.modal === 'iam' && dismissed !== 'iam' ? overlayMode : null;
  useEffect(() => {
    if (!overlayQuery.modal) setDismissed(null);
  }, [overlayQuery.modal]);
  const backup = useBackupImportExport();
  const adminConfig = useAdminConfig({ enabled: authed && canAdmin });

  // Back-button close for modals (Tier 1.6). When a modal opens we push a
  // history entry with ?modal=… so Back closes the modal instead of leaving
  // the page. On direct-load/shared link, closeOverlay replaces the URL.
  const { markPushed, closeOverlay } = useOverlayClose();

  const openModal = useCallback((modal: 'yaml' | 'iam', mode: 'import' | 'export') => {
    setDismissed(null);
    navigate(buildViewUrl('admin', adminPath, mode === 'export' ? { modal, mode } : { modal }));
    markPushed();
  }, [navigate, adminPath, markPushed]);
  const openYamlModal = useCallback((mode: 'import' | 'export') => openModal('yaml', mode), [openModal]);
  const openIamYamlModal = useCallback((mode: 'import' | 'export') => openModal('iam', mode), [openModal]);
  // An applied import reloads the page: the URL must not carry the dialog into the reload. No router guard asks: the input is applied.
  const reloadWithoutModal = useCallback(() => {
    window.history.replaceState(null, '', buildViewUrl('admin', adminPath));
    window.location.reload();
  }, [adminPath]);
  const openedModal = overlayQuery.modal ?? null;
  const closeModal = useCallback(() => {
    setDismissed(openedModal);
    closeOverlay(buildViewUrl('admin', adminPath), navigate);
  }, [closeOverlay, navigate, adminPath, openedModal]);

  // Global keyboard shortcuts (Wave 10 / 10.1 §10.3):
  //
  //   ⌘K / Ctrl+K — open the command palette (quick nav).
  //   ⌘S / Ctrl+S — Apply the current dirty section (if any). Does
  //                 NOT preventDefault when no dirty section handler
  //                 is registered, so the browser's native "save
  //                 page" fires normally on Diagnostics pages.
  //   ?           — open the shortcuts reference. Ignored when focus
  //                 is in an input / textarea / contenteditable so
  //                 the literal character still lands in text fields.
  //
  // Only active AFTER admin auth — no reason to hijack ⌘K on the
  // bootstrap login screen. Modifier match is strict (no shift / alt)
  // so we don't hijack ⌘⇧K (Chrome's "clear console") or ⌘⌥K.
  useEffect(() => {
    if (!authed) return;
    const onKey = (e: KeyboardEvent) => {
      const isBareCmdCtrl =
        (e.metaKey || e.ctrlKey) && !e.shiftKey && !e.altKey;
      if (isBareCmdCtrl && e.key.toLowerCase() === 'k') {
        e.preventDefault();
        setPaletteOpen(true);
        return;
      }
      if (isBareCmdCtrl && e.key.toLowerCase() === 's') {
        // Dispatch to the currently-visible section's Apply handler.
        // If nothing is registered (e.g. Diagnostics pages, clean
        // Configuration pages), let the browser's default fire — we
        // don't want to silently eat ⌘S when there's no contextual
        // meaning.
        if (activeApplyKeys.length > 0 && requestApplyFirst(activeApplyKeys)) {
          e.preventDefault();
        }
        return;
      }
      // `?` (shortcuts help) is handled app-wide by App's global listener,
      // not here — avoids a double-open when both fire.
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  }, [authed, activeApplyKeys]);

  // Memoised palette extra-actions. The underlying handlers
  // (`openYamlModal`, `onShowShortcuts`, `navigateAdmin`, `onBack`)
  // are stable, so the array only changes if those change. A fresh
  // array each render would invalidate the palette's useMemo chain
  // (commands → filtered) on every keystroke in the search input —
  // unnecessary work, especially on lower-powered devices.
  const paletteExtraActions = useMemo(
    () => [
      {
        id: 'action:show-yaml',
        label: 'Show YAML',
        hint: 'View current config as canonical YAML (secrets redacted)',
        keywords: 'show yaml view export download config copy',
        icon: <PaletteFileTextOutlined />,
        onRun: () => openYamlModal('export'),
      },
      {
        id: 'action:apply-yaml',
        label: 'Apply YAML',
        hint: 'Paste a YAML config document — validate, then apply',
        keywords: 'apply yaml import upload config paste',
        icon: <PaletteImportOutlined />,
        onRun: () => openYamlModal('import'),
      },
      {
        id: 'action:setup-wizard',
        label: 'Setup wizard',
        hint: 'Walk through the 5-step onboarding for a fresh deployment',
        keywords: 'setup wizard onboarding first-run init',
        icon: <RocketOutlined />,
        onRun: () => navigateAdmin('setup'),
      },
      {
        id: 'action:shortcuts-help',
        label: 'Keyboard shortcuts',
        hint: 'Show the full list of admin UI shortcuts',
        keywords: 'help shortcuts keyboard bindings',
        icon: <QuestionCircleOutlined />,
        shortcut: '?',
        onRun: () => onShowShortcuts(),
      },
      {
        id: 'action:back-to-browser',
        label: 'Back to Browser',
        hint: 'Leave admin and return to the S3 object browser',
        keywords: 'back browser exit close admin',
        icon: <LogoutOutlined />,
        onRun: () => onBack(),
      },
      ...THEME_STYLES.map((s) => ({
        id: `action:theme-style-${s.id}`,
        label: `${s.label} style`,
        hint: s.hint,
        keywords: 'theme style look appearance colours fonts',
        icon: <BgColorsOutlined />,
        onRun: () => setStyle(s.id),
      })),
      ...(onSwitchToNext
        ? [{
            id: 'action:interface-next',
            label: NEXT_INTERFACE_LABEL,
            hint: 'Open this page in the new interface',
            keywords: 'theme style look appearance interface new adwaita',
            icon: <AppstoreOutlined />,
            onRun: onSwitchToNext,
          }]
        : []),
    ],
    [navigateAdmin, onBack, onShowShortcuts, onSwitchToNext, openYamlModal, setStyle]
  );

  const navigateToGroup = useCallback(
    (groupId: number) => {
      setPendingGroupId(groupId);
      // Write ?group=<id> so the URL is the source of truth for the selection
      // (direct-load + Back/Forward). pendingGroupId stays as a fallback for
      // the rare case where the param is absent on mount.
      navigate(buildViewUrl('admin', 'access/groups', { group: String(groupId) }));
      setMobileNavOpen(false);
    },
    [navigate]
  );

  const routeCtx: AdminRouteContext = {
    onSessionExpired,
    onBack,
    navigateAdmin,
    navigateToGroup,
    pendingGroupId,
    clearPendingGroupId: () => setPendingGroupId(null),
    onExportBackup: backup.exportFullBackup,
    onImportBackup: backup.importFullBackup,
    configYaml: {
      onExportSettingsYaml: () => openYamlModal('export'),
      onImportSettingsYaml: () => openYamlModal('import'),
      onExportFullIam: () => openIamYamlModal('export'),
      onImportFullIam: () => openIamYamlModal('import'),
      // The server refuses the import in declarative mode (403 iam_declarative).
      importFullIamBlocked: adminConfig.data?.iam_mode === 'declarative' ? DECLARATIVE_IMPORT_BLOCKED : undefined,
    },
    search,
    proxyVersion,
  };

  // Session check, login gate or access denied, shared with the new Settings screens.
  if (!authed || gate.checkingSession) return <AdminGateScreen gate={gate} onBack={onBack} />;


  return (
    <div style={{
      display: 'flex',
      flexDirection: 'column',
      flex: 1,
      // The content pane scrolls inside the screen; the header stays.
      minHeight: 0,
      background: colors.BG_BASE,
    }}>
      <FullScreenHeader
        title="Admin settings"
        onBack={onBack}
        onShowShortcuts={onShowShortcuts}
        leading={
          isNarrow ? (
            <IconButton
              size="small"
              type="text"
              icon={<MenuOutlined />}
              onClick={() => setMobileNavOpen(true)}
              label="Open navigation"
              style={{ color: colors.TEXT_MUTED }}
            />
          ) : null
        }
        accountMenu={accountMenu}
      />
      <YamlImportExportModal
        open={yamlModalMode !== null}
        mode={yamlModalMode ?? 'export'}
        onClose={closeModal}
        onApplied={() => {
          // Soft refresh — reload the page so every panel re-fetches
          // from the updated /config endpoint. The alternative (piping
          // refresh signals to every tab's child component) is too
          // fragile for a surface this cross-cutting.
          reloadWithoutModal();
        }}
      />
      <FullIamYamlModal
        open={iamYamlMode !== null}
        mode={iamYamlMode ?? 'export'}
        onClose={closeModal}
        onApplied={() => {
          // Full IAM was reconciled — reload so every IAM-aware panel
          // (Users, Groups, Auth providers) re-fetches from the DB.
          reloadWithoutModal();
        }}
      />
      <ReloginModal />
      <RestoreBackupModal
        file={backup.restoreFile}
        onCancel={backup.cancelRestore}
        onRestore={backup.runBackupImport}
      />

      {/* ⌘K command palette — fuzzy navigation over every admin page,
          plus a handful of shell-level quick actions (Export YAML,
          Import YAML, Setup wizard, Back to Browser). Mounts here so
          the extra actions can close over the same setters already
          wired into the header buttons (no prop drilling).

          Gated on `paletteOpen` so the ~20-line `useMemo` chain
          inside (navCommands/actionCommands/allCommands/rows/items)
          doesn't re-evaluate on every AdminPage render while the
          palette is closed. Tradeoff: we skip the AntD close-fade
          animation — on Esc the modal snaps shut. Acceptable,
          imperceptible in practice. */}
      {paletteOpen && (
        <CommandPalette
          open={paletteOpen}
          onClose={() => setPaletteOpen(false)}
          onNavigateAdmin={navigateAdmin}
          extraActions={paletteExtraActions}
        />
      )}

      {/* Body: sidebar + content (§3.1 four-group IA) */}
      <div style={{ flex: 1, display: 'flex', overflow: 'hidden' }}>
        {/* Mobile drawer (Wave 10.1 §10.4) — same sidebar contents,
            slide-in from the left. Only rendered below 900px. The
            persistent sidebar (next block) hides on narrow viewports. */}
        {isNarrow && (
          <Drawer
            title={null}
            aria-label="Settings navigation"
            placement="left"
            open={mobileNavOpen}
            onClose={() => setMobileNavOpen(false)}
            afterOpenChange={(isOpen) => { if (isOpen) focusDrawerStart(); }}
            closable={false}
            size={260}
            styles={{
              body: { padding: 0, background: colors.BG_CARD },
              header: { display: 'none' },
            }}
          >
            <div style={{ display: 'flex', flexDirection: 'column', height: '100%' }}>
              <div style={{ flex: 1, minHeight: 0 }}>
                <AdminSidebar activePath={sidebarPath} onNavigate={navigateAdmin} />
              </div>
            </div>
          </Drawer>
        )}
        {/* Persistent sidebar. Hidden on narrow viewports (<900px) —
            replaced with the Drawer above. */}
        <div
          style={{
            display: isNarrow ? 'none' : 'flex',
            flexDirection: 'column',
            flexShrink: 0,
            borderRight: `1px solid ${colors.BORDER}`,
          }}
        >
          <div style={{ flex: 1, minHeight: 0 }}>
            <AdminSidebar activePath={sidebarPath} onNavigate={navigateAdmin} />
          </div>
        </div>

        {/* Content pane — single column, full width available.
            Config YAML actions now live in the avatar menu, so the
            header stays focused on navigation/account state while
            Configuration forms keep the space reclaimed from the old
            right rail. Apply/Discard for dirty state renders inline
            inside each section panel as an alert banner. */}
        <div
          className="dg-admin-pane"
          style={{
            flex: 1,
            // min-width:0 lets the flex pane shrink below content's intrinsic
            // width — without it, wide rows force horizontal overflow on mobile.
            minWidth: 0,
            overflow: 'auto',
            // A fill-height panel (Logs, Users) takes what the header and banners leave, so the pane does not scroll under it.
            display: 'flex',
            flexDirection: 'column',
          }}
        >
          <StorageBanner enabled={authed && canAdmin} onFix={() => navigateAdmin('system')} />
          {adminConfig.data?.config_file_writable === false && (
            // A read-only mount (Docker `:ro`, a Kubernetes subPath) keeps
            // applies live only until the next restart.
            <Alert
              type="warning"
              showIcon
              banner
              title={`${configFileNote()}.`}
            />
          )}
          {unknownPath ? (
            <AdminNotFound path={unknownPath} nearest={nearestAdminPath(unknownPath, ADMIN_LEAVES)} onNavigate={navigateAdmin} />
          ) : (
            <AdminRouteContent path={adminPath} ctx={routeCtx} />
          )}
        </div>
      </div>
    </div>
  );
}

/**
 * The dirty/apply key for the currently-active admin path — the leaf entry's
 * `dirtyKey` (its nav path for dirty-capable sub-panels, or the section name
 * for single-panel sections like Admission). ⌘S dispatches through this so it
 * reaches the visible panel's Apply handler, which registers under the SAME
 * per-leaf key (not the coarse `SectionName`). Returns undefined when the path
 * isn't a dirty-capable config leaf (Diagnostics, immediate-save CRUD, etc.).
 */
/// ⌘S dispatch candidates for a path: the single `applyKey` if set, else the
/// leaf's `dirtyKeys` (multi-editor pages like System register per-editor and
/// have no single applyKey — without this fallback ⌘S was dead there).
function applyKeysForPath(path: string): string[] {
  const entry = findEntry(ADMIN_IA, path);
  if (!entry) return [];
  if (entry.applyKey) return [entry.applyKey];
  return entry.dirtyKeys ?? [];
}
