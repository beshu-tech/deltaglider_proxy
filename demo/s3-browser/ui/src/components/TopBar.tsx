import { useRef, useState, useEffect } from 'react';
import { flushSync } from 'react-dom';
import { Layout, Space, Button, Input } from 'antd';
import type { InputRef } from 'antd';
import { MenuOutlined, SearchOutlined, CloseOutlined, ReloadOutlined, QuestionCircleOutlined, SettingOutlined, SunOutlined, MoonOutlined, CloudUploadOutlined } from '@ant-design/icons';
import { metaKeyLabel } from '../platform';
import Breadcrumb from './Breadcrumb';
import DeltaSavingsChip from './DeltaSavingsChip';
import BucketUsageChip from './BucketUsageChip';
import BucketPublicIcon from './BucketPublicIcon';
import type { DeltaSummary } from '../deltaSummary';
import { useColors, useTheme } from '../ThemeContext';
import { useDocumentEvent } from '../useDocumentEvent';
import { isTypingTarget, anyOverlayOpen } from '../keyboard';
import { useIsNarrow } from '../useIsNarrow';
import { HEADER_STATS_MIN_VIEWPORT } from '../browser/layout';
import { SPACE } from './shared-styles';
import { focusWhenPresent } from '../kit/focus';
import IconButton from './IconButton';

const { Header } = Layout;

interface Props {
  /** Active bucket (URL-derived) — threaded to the Breadcrumb so its links
   *  use the canonical bucket, not lagging s3client module state. */
  bucket: string;
  prefix: string;
  onNavigate: (prefix: string) => void;
  isMobile: boolean;
  onMenuClick: () => void;
  onRefresh: () => void;
  searchQuery: string;
  onSearchChange: (query: string) => void;
  refreshing: boolean;
  canRefresh?: boolean;
  /** Show the breadcrumb's backend-origin chip (admin-only). */
  canAdmin?: boolean;
  /** Open the keyboard-shortcuts help modal (header help icon). */
  onShowShortcuts?: () => void;
  accountMenu?: React.ReactNode;
  /** Labelled Settings entry point (administrators only). */
  onOpenSettings?: () => void;
  /** Aggregated delta savings for the current prefix view. Auto-hides when no deltas present. */
  deltaSummary?: DeltaSummary | null;
  /** The URL's bucket does not exist (or the user cannot see it): the header
   *  states no facts about it — no size, count, public marker or refresh (D12). */
  bucketMissing?: boolean;
  /** Open the upload page. On a phone the header has an upload icon: the
   *  sidebar drawer was the only way there (D51). */
  onUpload?: () => void;
  /** The account has no bucket: no folder to filter or refresh, and no sidebar behind the menu button. */
  noBuckets?: boolean;
}

function SearchInput({
  inputRef,
  placeholder,
  value,
  onChange,
  onClose,
  size,
  style,
}: {
  inputRef: React.Ref<InputRef>;
  placeholder: string;
  value: string;
  onChange: (value: string) => void;
  /** `fromKey`: closed with Esc, so focus goes back to the Search button. */
  onClose: (fromKey?: boolean) => void;
  size?: 'small' | 'middle' | 'large';
  style?: React.CSSProperties;
}) {
  const { TEXT_MUTED, BORDER, TEXT_PRIMARY } = useColors();
  return (
    <Input
      ref={inputRef}
      placeholder={placeholder}
      aria-label="Filter objects and folders"
      value={value}
      onChange={(e) => onChange(e.target.value)}
      onKeyDown={(e) => {
        // Esc clears the filter and leaves the box, as in the new interface.
        if (e.key === 'Escape') {
          e.preventDefault();
          e.stopPropagation();
          onClose(true);
        }
      }}
      prefix={<SearchOutlined aria-hidden="true" style={{ color: TEXT_MUTED }} />}
      suffix={
        <IconButton
          type="text"
          size="small"
          icon={<CloseOutlined />}
          label="Close search"
          style={{ color: TEXT_MUTED, fontSize: 12 }}
          onClick={() => onClose()}
        />
      }
      allowClear={false}
      size={size}
      style={{
        background: 'var(--input-bg)',
        borderColor: BORDER,
        color: TEXT_PRIMARY,
        fontFamily: "var(--font-mono)",
        fontSize: 13,
        ...style,
      }}
    />
  );
}

export default function TopBar({ bucket, prefix, onNavigate, isMobile, onMenuClick, onRefresh, searchQuery, onSearchChange, refreshing, canRefresh = true, canAdmin = false, onShowShortcuts, accountMenu, onOpenSettings, deltaSummary = null, bucketMissing = false, onUpload, noBuckets = false }: Props) {
  const { ACCENT_BLUE, TEXT_MUTED, BORDER } = useColors();
  const { isDark, toggleTheme } = useTheme();
  // Open when the URL already carries a filter (?q= from a deep link, reload
  // or Back): a filtered list with no visible search box looked like missing
  // files.
  const [searchOpen, setSearchOpen] = useState(() => !!searchQuery);
  // Narrow window: the bucket totals move to the listing's footer
  // (BrowserScreen), and the savings chip keeps its place here.
  const statsInFooter = useIsNarrow(HEADER_STATS_MIN_VIEWPORT);
  const bucketFacts = !!bucket && !bucketMissing;
  const inputRef = useRef<InputRef>(null);
  useEffect(() => {
    if (searchQuery) setSearchOpen(true);
  }, [searchQuery]);

  // "/" opens search — the usual web convention, and the box is otherwise
  // reachable only through the magnifier icon.
  useDocumentEvent('keydown', (e) => {
    if (e.key !== '/' || e.metaKey || e.ctrlKey || e.altKey || noBuckets) return;
    if (isTypingTarget(e.target) || anyOverlayOpen()) return;
    e.preventDefault();
    // Mount the box and focus it in this same tick, or the first characters
    // typed right after "/" are lost.
    flushSync(() => setSearchOpen(true));
    inputRef.current?.focus();
  });

  useEffect(() => {
    if (searchOpen) {
      setTimeout(() => inputRef.current?.focus(), 50);
    }
  }, [searchOpen]);

  const searchButton = useRef<HTMLAnchorElement | HTMLButtonElement>(null);
  const handleCloseSearch = (fromKey = false) => {
    setSearchOpen(false);
    onSearchChange('');
    if (fromKey) focusWhenPresent(() => searchButton.current);
  };

  return (
    <Header
      style={{
        display: 'flex',
        alignItems: 'center',
        justifyContent: 'space-between',
        // The stats never run into the icon group.
        gap: isMobile ? SPACE.xs : SPACE.lg,
        padding: isMobile ? `0 ${SPACE.sm}px` : `0 ${SPACE.md}px`,
        // A phone puts the breadcrumb on its own row: beside 5 icons it got 20 px.
        ...(isMobile ? { flexWrap: 'wrap' as const, minHeight: 52, height: 'auto', lineHeight: '44px', paddingBlock: 4, rowGap: 0 } : { height: 52, lineHeight: '52px' }),
        background: 'var(--toolbar-bg)',
        borderBottom: `1px solid ${BORDER}`,
      }}
    >
      {/* Left: hamburger + one-line breadcrumb on mobile, breadcrumb or search
          on desktop. overflow:hidden keeps anything here from ever covering
          the action icons on the right. */}
      <div style={{ flex: 1, minWidth: 0, display: 'flex', alignItems: 'center', gap: SPACE.sm, overflow: 'hidden' }}>
        {isMobile && !noBuckets && (
          <>
            <IconButton type="text" icon={<MenuOutlined />} onClick={onMenuClick} size="small" label="Open navigation menu" />
          </>
        )}
        {!isMobile && (
          <>
            {/* The breadcrumb stays while the filter is open: the filter
                works on this folder, so the folder stays named. */}
            <Breadcrumb bucket={bucket} prefix={prefix} onNavigate={onNavigate} canAdmin={canAdmin} />
            {searchOpen ? (
              <SearchInput
                inputRef={inputRef}
                placeholder="Filter this folder"
                value={searchQuery}
                onChange={onSearchChange}
                onClose={handleCloseSearch}
                style={{ flex: '1 1 240px', maxWidth: 360, minWidth: 160 }}
              />
            ) : (
              // The facts give way before the breadcrumb (D6): a narrow header
              // shows the savings percent only, and in the last resort this
              // group is clipped, never the current folder.
              <div style={{ display: 'flex', alignItems: 'center', gap: SPACE.sm, minWidth: 0, flex: '0 1000 auto', overflow: 'hidden' }}>
                {bucketFacts && <BucketPublicIcon bucket={bucket} canAdmin={canAdmin} prefix={prefix} label={!statsInFooter} />}
                {bucketFacts && !statsInFooter && <BucketUsageChip bucket={bucket} canAdmin={canAdmin} inFolder={!!prefix} />}
                {!bucketMissing && <DeltaSavingsChip summary={deltaSummary} compact={statsInFooter} />}
              </div>
            )}
          </>
        )}
      </div>

      {isMobile && bucket && (
        <div style={{ order: 3, flex: '1 0 100%', minWidth: 0, display: 'flex', alignItems: 'center', lineHeight: '32px', paddingBlockEnd: 4 }}>
          <Breadcrumb bucket={bucket} prefix={prefix} onNavigate={onNavigate} compact />
        </div>
      )}

      {/* Right: action icons */}
      <Space size={4} style={{ flexShrink: 0 }}>
        {isMobile && searchOpen ? (
          <SearchInput
            inputRef={inputRef}
            placeholder="Filter this folder"
            value={searchQuery}
            onChange={onSearchChange}
            onClose={handleCloseSearch}
            size="small"
            style={{ width: 160 }}
          />
        ) : !noBuckets && (
          <IconButton
              ref={searchButton}
              type="text"
              icon={<SearchOutlined />}
              size="small"
              label="Filter this folder"
              style={{ color: searchOpen ? ACCENT_BLUE : TEXT_MUTED, transition: 'color 0.15s' }}
              onClick={() => setSearchOpen(!searchOpen)}
            />
        )}
        {isMobile && onUpload && bucketFacts && !searchOpen && (
          <IconButton
            type="text"
            icon={<CloudUploadOutlined />}
            size="small"
            label="Upload files"
            onClick={onUpload}
            style={{ color: TEXT_MUTED }}
          />
        )}
        {canRefresh && !bucketMissing && !noBuckets && (
          <IconButton
            type="text"
            icon={<ReloadOutlined spin={refreshing} />}
            size="small"
            onClick={onRefresh}
            label="Refresh object list"
            style={{ color: TEXT_MUTED, transition: 'color 0.15s' }}
          />
        )}
        {/* A phone has no keyboard, and at 320 px this button left no room for the menu button. */}
        {onShowShortcuts && !isMobile && (
          <IconButton
            type="text"
            icon={<QuestionCircleOutlined />}
            size="small"
            hint={`press ?, or ${metaKeyLabel()}+/ for the docs`}
            label="Keyboard shortcuts"
            onClick={onShowShortcuts}
            style={{ color: TEXT_MUTED, transition: 'color 0.15s' }}
          />
        )}
        {/* Phones keep the header for navigation; the account menu has the toggle. */}
        {!isMobile && <IconButton
          type="text"
          icon={isDark ? <SunOutlined /> : <MoonOutlined />}
          size="small"
          label={isDark ? 'Switch to light mode' : 'Switch to dark mode'}
          onClick={toggleTheme}
          style={{ color: TEXT_MUTED, transition: 'color 0.15s' }}
        />}
        {onOpenSettings && (
          <Button
            type="text"
            icon={<SettingOutlined />}
            size="small"
            title={`Settings (${metaKeyLabel()}+,)`}
            aria-label="Settings"
            onClick={onOpenSettings}
            style={{ color: TEXT_MUTED, transition: 'color 0.15s' }}
          >
            {isMobile ? null : 'Settings'}
          </Button>
        )}
        {accountMenu}
      </Space>
    </Header>
  );
}
