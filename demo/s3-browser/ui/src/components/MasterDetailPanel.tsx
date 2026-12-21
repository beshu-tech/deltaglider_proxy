import { CONTENT_WIDE, SPACE } from './shared-styles';
import type { ReactNode } from 'react';
import { Button, Typography, Input } from 'antd';
import { PlusOutlined, SearchOutlined } from '@ant-design/icons';
import { useColors } from '../ThemeContext';
import { ErrorState, LoadingState } from './StatePlaceholders';
import PageActions from './PageActions';
import './MasterDetailPanel.css';
import { activateOnKey } from '../keyboard';
import { tint } from '../themeVars';

const { Text } = Typography;

/**
 * Generic master-detail scaffolding shared by UsersPanel and GroupsPanel.
 *
 * Owns ONLY the presentational shell + selection/hover interaction:
 *   - the outer column flex + optional `banner` slot
 *   - the fixed-width left list (title, New button, search input, list states)
 *   - per-row selection highlight + hover background chrome
 *   - the right-hand detail pane
 *
 * Data fetching, mutation, and the row/detail bodies stay in the consumer —
 * the panels differ in those and must not be forced into a shared data layer.
 * `renderRowBody` provides the inner row content (the consumer keeps full
 * control of icons/badges/labels/per-row action buttons); this component wraps
 * it with the selection/hover container and stable React key.
 */
interface MasterDetailPanelProps<T> {
  /** Optional banner rendered above the split (e.g. IamSourceBanner). */
  banner?: ReactNode;
  title: string;
  searchPlaceholder: string;

  items: T[];
  getId: (item: T) => number;
  /** True when `item` is the selected row and the panel is not in create mode. */
  isSelected: (item: T) => boolean;
  renderRowBody: (item: T) => ReactNode;
  /**
   * Per-row buttons (Duplicate…). Rendered NEXT TO the row's own button, not
   * inside it: a button inside role="button" is unreachable for assistive
   * technology (axe nested-interactive).
   */
  renderRowActions?: (item: T) => ReactNode;
  onSelect: (item: T) => void;
  /** Vertical padding for each row — users use 12px, groups 10px. */
  rowPadding: string;
  /** Optional className applied to each row container (users use "user-list-item"). */
  rowClassName?: string;

  onCreate: () => void;
  /**
   * Read-only mode (declarative IAM): hides the "New" toolbar button. Per-row
   * action buttons live in the consumer's `renderRowBody`, so the consumer is
   * responsible for hiding those too — this flag only governs the shared shell.
   */
  readOnly?: boolean;
  search: string;
  onSearchChange: (value: string) => void;

  loading: boolean;
  /** The load failure (any error value): ONE ErrorState in the list,
   *  with Retry when `onRetry` is given. */
  error: unknown;
  onRetry?: () => unknown;
  /**
   * Rendered in the list area when there are zero items and not loading/error.
   * Leave it out when the detail pane already shows the empty state, so the
   * page says "nothing here" once, not twice.
   */
  listEmptyState?: ReactNode;

  /** The detail pane shows a form (a row is open, or a new one is being made), not the empty state. */
  detailOpen: boolean;
  /** The right-hand detail pane (form-or-empty-state). */
  detail: ReactNode;
}

export default function MasterDetailPanel<T>({
  banner,
  title,
  searchPlaceholder,
  items,
  getId,
  isSelected,
  renderRowBody,
  renderRowActions,
  onSelect,
  rowPadding,
  rowClassName,
  onCreate,
  readOnly = false,
  search,
  onSearchChange,
  loading,
  error,
  onRetry,
  listEmptyState,
  detailOpen,
  detail,
}: MasterDetailPanelProps<T>) {
  const colors = useColors();

  return (
    <div
      className="dg-master-detail"
      data-detail-open={detailOpen ? '' : undefined}
      style={
        {
          display: 'flex',
          flexDirection: 'column',
          flex: '1 1 0',
          minHeight: 0,
          overflow: 'hidden',
          // The shared wide content column, like every other admin page.
          width: '100%',
          maxWidth: CONTENT_WIDE,
          margin: 0,
        } as React.CSSProperties
      }
    >
      {banner !== undefined && (
        <div style={{ padding: '12px 16px 0' }}>{banner}</div>
      )}
      {/* Split: side-by-side on a wide container, stacked (list-over-detail) on
          narrow via the container query in MasterDetailPanel.css. */}
      <div className="dg-md-split" style={{ display: 'flex', flex: 1, overflow: 'hidden' }}>
        {/* Left: List */}
        <div
          className="dg-md-list"
          style={{
            width: 300,
            minWidth: 260,
            borderRight: `1px solid ${colors.BORDER}`,
            display: 'flex',
            flexDirection: 'column',
            overflow: 'hidden',
          }}
        >
          <div style={{ padding: '16px 16px 12px', borderBottom: `1px solid ${colors.BORDER}` }}>
            <div style={{ marginBottom: 8 }}>
              <Text strong style={{ fontSize: 14 }}>{title}</Text>
            </div>
            {/* The page's primary action goes in the page header (PageActions). */}
            {!readOnly && (
              <PageActions>
                <Button
                  data-testid={`md-new-${title.toLowerCase().replace(/\s+/g, '-')}`}
                  type="primary"
                  icon={<PlusOutlined />}
                  onClick={onCreate}
                >
                  New {(title.replace(/s$/, '') || title).toLowerCase()}
                </Button>
              </PageActions>
            )}
            <Input
              aria-label={searchPlaceholder || 'Search'}
              prefix={<SearchOutlined style={{ color: colors.TEXT_MUTED }} />}
              placeholder={searchPlaceholder}
              value={search}
              onChange={e => onSearchChange(e.target.value)}
              allowClear
              size="small"
            />
          </div>

          <div style={{ flex: 1, overflow: 'auto', padding: '4px 0' }}>
            {/* Exactly one of loading / error / empty (UX harvest D16, D17). */}
            {loading && items.length === 0 && (
              <div style={{ padding: '0 16px' }}>
                <LoadingState variant="list" rows={4} label={`Loading ${title.toLowerCase()}`} />
              </div>
            )}
            {!loading && Boolean(error) && items.length === 0 && (
              <ErrorState compact error={error} what={`the ${title.toLowerCase()}`} onRetry={onRetry} />
            )}
            {!loading && items.length === 0 && !error && listEmptyState}
            {items.map(item => {
              const selected = isSelected(item);
              const actions = renderRowActions?.(item);
              return (
                <div
                  key={getId(item)}
                  className={[rowClassName, selected ? undefined : 'dg-hover-surface'].filter(Boolean).join(' ')}
                  style={{
                    background: selected ? tint(colors.ACCENT_BLUE, 9) : 'transparent',
                    borderLeft: selected ? `3px solid ${colors.ACCENT_BLUE}` : '3px solid transparent',
                    transition: 'all 0.15s ease',
                    position: 'relative',
                  }}
                >
                  <div
                    role="button"
                    tabIndex={0}
                    aria-current={selected || undefined}
                    onClick={() => onSelect(item)}
                    onKeyDown={activateOnKey(() => onSelect(item))}
                    style={{ padding: rowPadding, paddingRight: actions ? SPACE.xl + SPACE.xs : undefined, cursor: 'pointer' }}
                  >
                    {renderRowBody(item)}
                  </div>
                  {actions && <div style={{ position: 'absolute', top: 8, right: 8 }}>{actions}</div>}
                </div>
              );
            })}
          </div>
        </div>

        {/* Right: Detail */}
        <div className="dg-md-detail" style={{ flex: 1, overflow: 'auto', background: colors.BG_CARD }}>
          {detail}
        </div>
      </div>
    </div>
  );
}
