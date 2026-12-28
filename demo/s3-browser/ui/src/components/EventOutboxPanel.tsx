import { formatDateTime } from '../dateTime';
import ListFilter from './ListFilter';
import { useMemo, useState, type ReactNode } from 'react';
import { FAILED_STEP, FAILED_WHY, RECORDS_HINT } from './eventDeliveryTexts';
import { withKeyboardSort } from '../tableSort';
import { confirmDialog } from '../confirmDialog';
import { Button, Select, Space, Switch, Tag, Typography } from 'antd';
import NamedTable from './NamedTable';
import { message } from '../toast';
import {
  DeleteOutlined,
  InboxOutlined,
  ReloadOutlined,
  SyncOutlined,
} from '@ant-design/icons';
import type { ColumnsType, TablePaginationConfig } from 'antd/es/table';
import type { SorterResult } from 'antd/es/table/interface';
import { useColors } from '../ThemeContext';
import {
  DELIVERY_STATE,
  deliveryStateOf,
  type EndpointDelivery,
  type EventOutboxRecord,
  type EventOutboxStatus,
} from '../adminApi';
import { CARD_RADIUS, contentColumn, CONTENT_WIDE, SPACE, BREAKPOINT } from './shared-styles';
import { EmptyState, LoadingState, QueryState } from './StatePlaceholders';
import PathText from './PathText';
import TruncatedName from './TruncatedName';
import { plainError } from '../plainError';
import { useIsNarrow } from '../useIsNarrow';
import { isSessionExpired } from '../errorHandling';
import { useSessionExpiredOn } from '../hooks/useSessionExpiredOn';
import {
  useEventOutboxPage,
  usePurgeFailedEvents,
  useRequeueEvent,
  useRequeueEvents,
} from '../queries/eventOutbox';
import { RelativeSeconds } from './RelativeTime';
import { tickPeriodMs, useNow } from '../hooks/useNow';
import { countTone, endpointDeliverySummary, eventStatusTone, eventStatusWord } from '../statusTone';
import { tint } from '../themeVars';
import { PAGER_LOCALE } from './pagerLocale';
import CodeChip from './CodeChip';

const { Text } = Typography;
const DEFAULT_PAGE_SIZE = 50;
const PAGE_SIZE_OPTIONS = [25, 50, 100, 250];
const EMPTY_COUNTS = { pending: 0, in_progress: 0, delivered: 0, failed: 0, not_sent: 0 };

interface Props {
  onSessionExpired?: () => void;
}

type StatusFilter = EventOutboxStatus | 'all';
type SortOrder = 'asc' | 'desc';

function fmtUnix(ts: number | null | undefined): string {
  if (!ts) return '—';
  return formatDateTime(ts * 1000);
}

/** Unix SECONDS → relative time with its absolute time on hover. `future` because a row's
 *  `next_attempt_at` is scheduled ahead ("in 5m"). */
function fmtRelative(ts: number | null | undefined) {
  return <RelativeSeconds ts={ts} future />;
}

/** Second line of the Timing cell: what happens next to this event. A due time is judged on the ticking clock, like the time text. */
function NextStep({ row }: { row: EventOutboxRecord }): ReactNode {
  const due = row.next_attempt_at ? row.next_attempt_at * 1000 : null;
  const now = useNow(tickPeriodMs(due ? (Date.now() - due) / 1000 : 3600));
  if (row.delivered_at) return <>{row.status === 'not_sent' ? 'checked' : 'delivered'} {fmtRelative(row.delivered_at)}</>;
  if (row.status === 'failed') return FAILED_STEP;
  if (due) return due <= now ? 'next try due now' : <>next try {fmtRelative(row.next_attempt_at)}</>;
  return <>queued {fmtRelative(row.created_at)}</>;
}

/** A bulk-action label: the count only when there is something to act on
 *  (a disabled "Purge failed (0)" says the same thing twice). */
function bulkLabel(label: string, count: number): string {
  return count > 0 ? `${label} (${count})` : label;
}

/** The width of the full table, and the viewport from which it fits beside the 220 px sidebar. */
const TABLE_MIN_WIDTH = 1040;
const TABLE_FITS_FROM = 1320;

export default function EventOutboxPanel({ onSessionExpired }: Props) {
  const colors = useColors();
  // Phone: hide the secondary columns; the table keeps its own scroller.
  const narrow = useIsNarrow(BREAKPOINT.phone);
  // The 8-column table needs the sidebar's width and its own: below this a row is stacked, never scrolled sideways.
  const stacked = useIsNarrow(TABLE_FITS_FROM);
  const [filter, setFilter] = useState('');
  const [status, setStatus] = useState<StatusFilter>('all');
  const [page, setPage] = useState(1);
  const [pageSize, setPageSize] = useState(DEFAULT_PAGE_SIZE);
  const [sort, setSort] = useState('occurred_at');
  const [order, setOrder] = useState<SortOrder>('desc');
  const [autoRefresh, setAutoRefresh] = useState(false);
  const [requeueing, setRequeueing] = useState<number | 'bulk' | 'purge' | null>(null);

  // Polled every 3 s while auto-refresh is on; paused in a background tab.
  const outbox = useEventOutboxPage(
    { limit: pageSize, offset: (page - 1) * pageSize, status, sort, order },
    autoRefresh ? 3000 : false,
  );
  const requeueOneMutation = useRequeueEvent();
  const requeueManyMutation = useRequeueEvents();
  const purgeMutation = usePurgeFailedEvents();
  const rows = useMemo(() => outbox.data?.rows ?? [], [outbox.data]);
  const counts = outbox.data?.counts ?? EMPTY_COUNTS;
  const total = outbox.data?.total ?? 0;
  const deliveryState = outbox.data ? deliveryStateOf(outbox.data) : 'disabled';
  const loading = outbox.isFetching;
  const refresh = () => outbox.refetch();
  useSessionExpiredOn(outbox.error, onSessionExpired);
  // An expired session goes to sign-in (above); it is not an error state here.
  const view = { ...outbox, error: outbox.error && !isSessionExpired(outbox.error) ? outbox.error : null };

  const filtered = useMemo(() => {
    const q = filter.trim().toLowerCase();
    if (!q) return rows;
    return rows.filter((row) =>
      `${row.kind} ${row.bucket} ${row.key} ${row.source} ${row.status} ${row.last_error || ''}`
        .toLowerCase()
        .includes(q),
    );
  }, [filter, rows]);

  const visibleFailedIds = useMemo(
    () => filtered.filter((row) => row.status === 'failed').map((row) => row.id),
    [filtered],
  );

  const onTableChange = (
    pagination: TablePaginationConfig,
    _filters: Record<string, unknown>,
    sorter: SorterResult<EventOutboxRecord> | SorterResult<EventOutboxRecord>[],
  ) => {
    setPage(pagination.current || 1);
    setPageSize(pagination.pageSize || DEFAULT_PAGE_SIZE);

    const activeSorter = Array.isArray(sorter) ? sorter[0] : sorter;
    if (activeSorter?.field && activeSorter.order) {
      setSort(String(activeSorter.field));
      setOrder(activeSorter.order === 'ascend' ? 'asc' : 'desc');
    } else {
      setSort('occurred_at');
      setOrder('desc');
    }
  };

  const columns: ColumnsType<EventOutboxRecord> = [
    {
      title: 'ID',
      dataIndex: 'id',
      key: 'id',
      width: 72,
      sorter: true,
      sortOrder: sort === 'id' ? (order === 'asc' ? 'ascend' : 'descend') : null,
      render: (id: number) => <CodeChip>#{id}</CodeChip>,
    },
    {
      title: 'Status',
      dataIndex: 'status',
      key: 'status',
      width: 120,
      sorter: true,
      sortOrder: sort === 'status' ? (order === 'asc' ? 'ascend' : 'descend') : null,
      render: (value: EventOutboxStatus, row) => {
        const summary = endpointDeliverySummary(row.deliveries ?? []);
        return (
          <div title={`Attempts: ${row.attempts}${row.claimed_by ? ` · claimed by ${row.claimed_by}` : ''}`}>
            <Tag color={eventStatusTone(value, row.attempts)}>{eventStatusWord(value)}</Tag>
            <Text type="secondary" style={{ display: 'block', fontSize: 11, marginTop: 2 }}>
              {row.status === 'not_sent' ? 'no destination matches' : `${row.attempts} attempt${row.attempts === 1 ? '' : 's'}`}
              {summary && (
                <>
                  {' · '}
                  <Text type={summary.tone === 'success' ? 'secondary' : 'warning'} style={{ fontSize: 11 }}>
                    {summary.text}
                  </Text>
                </>
              )}
            </Text>
          </div>
        );
      },
    },
    {
      title: 'Kind',
      dataIndex: 'kind',
      key: 'kind',
      width: 170,
      responsive: ['md'],
      sorter: true,
      sortOrder: sort === 'kind' ? (order === 'asc' ? 'ascend' : 'descend') : null,
      render: (_: string, row) => (
        <div title={`${row.kind} · ${row.source}`} style={{ minWidth: 0 }}>
          <Text style={{ display: 'block', fontSize: 12, overflow: 'hidden', textOverflow: 'ellipsis', whiteSpace: 'nowrap' }}>{row.kind}</Text>
          <Text type="secondary" style={{ display: 'block', fontSize: 11, overflow: 'hidden', textOverflow: 'ellipsis', whiteSpace: 'nowrap' }}>{row.source}</Text>
        </div>
      ),
    },
    {
      title: 'Object',
      dataIndex: 'key',
      key: 'key',
      width: 250,
      sorter: true,
      sortOrder: sort === 'key' ? (order === 'asc' ? 'ascend' : 'descend') : null,
      render: (_: string, row) => (
        <div title={`${row.bucket}/${row.key}`} style={{ minWidth: 0 }}>
          <TruncatedName text={row.bucket} title={false} style={{ fontFamily: 'var(--font-mono)', fontSize: 12 }} />
          <TruncatedName text={row.key || '—'} title={false} style={{ fontSize: 12 }} />
        </div>
      ),
    },
    {
      title: 'Timing',
      dataIndex: 'occurred_at',
      key: 'occurred_at',
      width: 160,
      responsive: ['sm'],
      sorter: true,
      defaultSortOrder: 'descend',
      sortOrder: sort === 'occurred_at' ? (order === 'asc' ? 'ascend' : 'descend') : null,
      render: (value: number, row) => (
        <div
          title={[
            `Occurred ${fmtUnix(value)}`,
            `queued ${fmtUnix(row.created_at)}`,
            row.delivered_at ? `delivered ${fmtUnix(row.delivered_at)}` : row.next_attempt_at ? `next try ${fmtUnix(row.next_attempt_at)}` : '',
          ].filter(Boolean).join(' · ')}
        >
          <Text style={{ display: 'block', fontSize: 12 }}>{fmtRelative(value)}</Text>
          <Text type="secondary" style={{ display: 'block', fontSize: 11 }}>
            <NextStep row={row} />
          </Text>
        </div>
      ),
    },
    {
      title: 'Error / Payload',
      key: 'last_error',
      responsive: ['md'],
      // No fixed width: this column takes the space that is left, so the
      // table fits the page at desktop widths.
      render: (_: unknown, row) => {
        const text = row.last_error || JSON.stringify(row.payload);
        return (
          <Text
            type={row.last_error ? 'danger' : 'secondary'}
            title={text}
            style={{ display: 'block', overflow: 'hidden', textOverflow: 'ellipsis', whiteSpace: 'nowrap' }}
          >
            {text}
          </Text>
        );
      },
    },
    {
      title: 'Action',
      key: 'action',
      // Not `fixed: 'right'`: a sticky column covers the columns behind it
      // while the table scrolls sideways, and their headers read as clipped
      // fragments ("NI" for "Next try").
      width: 116,
      render: (_: unknown, row) => (
        <Button
          size="small"
          icon={<SyncOutlined />}
          disabled={row.status !== 'failed'}
          loading={requeueing === row.id}
          onClick={() => void requeueOne(row.id)}
        >
          Requeue
        </Button>
      ),
    },
  ];

  /** Phone (UX harvest D40): ONE column that stacks an event as a card, so
   *  the table fits 390 px with no sideways scroll and keeps its sort
   *  (by time) and pagination. */
  const narrowColumns: ColumnsType<EventOutboxRecord> = [
    {
      title: 'Event',
      dataIndex: 'occurred_at',
      key: 'occurred_at',
      sorter: true,
      sortOrder: sort === 'occurred_at' ? (order === 'asc' ? 'ascend' : 'descend') : null,
      render: (_: number, row) => (
        <div style={{ display: 'flex', flexDirection: 'column', gap: SPACE.xxs, minWidth: 0 }}>
          <div style={{ display: 'flex', alignItems: 'center', gap: SPACE.xs, flexWrap: 'wrap' }}>
            <Tag color={eventStatusTone(row.status, row.attempts)} style={{ marginInlineEnd: 0 }}>{eventStatusWord(row.status)}</Tag>
            <Text type="secondary" style={{ fontSize: 11 }}>
              {fmtRelative(row.occurred_at)} · <NextStep row={row} />
            </Text>
          </div>
          <PathText text={`${row.bucket}/${row.key || ''}`} style={{ fontFamily: 'var(--font-mono)', fontSize: 12 }} />
          <Text type="secondary" style={{ fontSize: 11 }}>{row.kind}</Text>
          {row.last_error && (
            <Text type="danger" style={{ fontSize: 11, overflowWrap: 'anywhere' }}>{row.last_error}</Text>
          )}
          {row.status === 'failed' && (
            <Button
              size="small"
              icon={<SyncOutlined />}
              loading={requeueing === row.id}
              onClick={() => void requeueOne(row.id)}
              style={{ alignSelf: 'flex-start' }}
            >
              Requeue
            </Button>
          )}
        </div>
      ),
    },
  ];

  const requeueOne = async (id: number) => {
    try {
      setRequeueing(id);
      const res = await requeueOneMutation.mutateAsync(id);
      message.success(`Requeued ${res.requeued} event`);
    } catch (e) {
      if (isSessionExpired(e)) {
        onSessionExpired?.();
        return;
      }
      message.error(plainError(e, 'The proxy could not requeue the event.').text);
    } finally {
      setRequeueing(null);
    }
  };

  const requeueVisibleFailed = async () => {
    if (visibleFailedIds.length === 0) return;
    try {
      setRequeueing('bulk');
      const res = await requeueManyMutation.mutateAsync(visibleFailedIds);
      message.success(`Requeued ${res.requeued} failed event${res.requeued === 1 ? '' : 's'}`);
    } catch (e) {
      if (isSessionExpired(e)) {
        onSessionExpired?.();
        return;
      }
      message.error(plainError(e, 'The proxy could not requeue the failed events.').text);
    } finally {
      setRequeueing(null);
    }
  };

  const purgeFailed = async () => {
    if (!(await confirmDialog({
      title: `Permanently delete all ${counts.failed} failed event(s)?`,
      content: FAILED_WHY,
      okText: 'Delete',
      danger: true,
    }))) {
      return;
    }
    try {
      setRequeueing('purge');
      const res = await purgeMutation.mutateAsync();
      message.success(`Purged ${res.purged} failed event${res.purged === 1 ? '' : 's'}`);
    } catch (e) {
      if (isSessionExpired(e)) {
        onSessionExpired?.();
        return;
      }
      message.error(plainError(e, 'The proxy could not delete the failed events.').text);
    } finally {
      setRequeueing(null);
    }
  };

  return (
    <div style={{ ...contentColumn(CONTENT_WIDE), display: 'flex', flexDirection: 'column', gap: SPACE.sm }}>
      <div style={{ display: 'flex', gap: SPACE.xs, alignItems: 'center', flexWrap: 'wrap' }}>
        <ListFilter
          label="Search loaded rows"
          placeholder="Search loaded rows..."
          value={filter}
          onChange={setFilter}
          style={{ flex: narrow ? '1 1 100%' : '0 1 300px', minWidth: 0 }}
        />
        <Select
          aria-label="Status filter"
          value={status}
          onChange={(value) => {
            setStatus(value);
            setPage(1);
          }}
          style={{ width: 170, flex: narrow ? '1 1 140px' : undefined }}
          options={[
            { value: 'all', label: 'All statuses' },
            { value: 'pending', label: `Pending (${counts.pending})` },
            { value: 'in_progress', label: `In progress (${counts.in_progress})` },
            { value: 'failed', label: `Failed (${counts.failed})` },
            { value: 'delivered', label: `Delivered (${counts.delivered})` },
            { value: 'not_sent', label: `Not sent (${counts.not_sent})` },
          ]}
        />
        <Button icon={<ReloadOutlined />} onClick={() => void refresh()} loading={loading && !autoRefresh} style={{ flex: narrow ? '1 1 140px' : undefined }}>
          Refresh
        </Button>
        <Button
          icon={<SyncOutlined />}
          onClick={() => void requeueVisibleFailed()}
          disabled={visibleFailedIds.length === 0}
          loading={requeueing === 'bulk'}
          title="Requeue the failed events on this page"
          style={{ flex: narrow ? '1 1 140px' : undefined }}
        >
          {bulkLabel('Requeue failed', visibleFailedIds.length)}
        </Button>
        {/* eslint-disable-next-line no-restricted-syntax -- toolbar bulk action (confirmed), not a row action */}
        <Button
          danger
          icon={<DeleteOutlined />}
          onClick={() => void purgeFailed()}
          disabled={counts.failed === 0}
          loading={requeueing === 'purge'}
          title="Permanently delete all failed events"
          style={{ flex: narrow ? '1 1 140px' : undefined }}
        >
          {bulkLabel('Purge failed', counts.failed)}
        </Button>
        <Space size={6}>
          <Switch id="outbox-auto-refresh" size="small" checked={autoRefresh} onChange={setAutoRefresh} />
          <label htmlFor="outbox-auto-refresh" style={{ fontSize: 12, color: colors.TEXT_MUTED }}>Auto-refresh (3s)</label>
        </Space>
        <Tag
          color={DELIVERY_STATE[deliveryState].color}
          title="Delivery runs in the background. Pending events stay queued; failed events can be requeued."
          style={{ marginInlineEnd: 0 }}
        >
          delivery {DELIVERY_STATE[deliveryState].label.toLowerCase()}
        </Tag>
        <Text type="secondary" style={{ fontSize: 12 }}>
          {filtered.length} shown on this page · {total} total
        </Text>
      </div>

      {/* A grid, not a wrapping row: four counters on a phone wrapped 3 + 1. */}
      <div style={{ display: 'grid', gridTemplateColumns: 'repeat(auto-fit, minmax(150px, 1fr))', gap: SPACE.xs }}>
        <CountPill label="Pending" value={counts.pending} colour="default" active={status === 'pending'} onClick={() => { setStatus('pending'); setPage(1); }} />
        <CountPill label="In progress" value={counts.in_progress} colour={countTone(counts.in_progress, 'processing')} active={status === 'in_progress'} onClick={() => { setStatus('in_progress'); setPage(1); }} />
        <CountPill label="Failed" value={counts.failed} colour={countTone(counts.failed, 'error')} active={status === 'failed'} onClick={() => { setStatus('failed'); setPage(1); }} />
        <CountPill label="Delivered" value={counts.delivered} colour={countTone(counts.delivered, 'success')} active={status === 'delivered'} onClick={() => { setStatus('delivered'); setPage(1); }} />
        <CountPill label="Not sent" value={counts.not_sent} colour="default" active={status === 'not_sent'} onClick={() => { setStatus('not_sent'); setPage(1); }} />
        {status !== 'all' && (
          <Button size="small" onClick={() => { setStatus('all'); setPage(1); }}>
            Clear status filter
          </Button>
        )}
      </div>

      {/* Server-paginated, sorted table. On a phone it has ONE stacked
          column (narrowColumns), so nothing scrolls sideways. */}
      <div style={{ border: `1px solid ${colors.BORDER}`, borderRadius: CARD_RADIUS, overflow: 'hidden', background: colors.BG_CARD }}>
        <QueryState
          query={view}
          what="the event log"
          loading={<div style={{ padding: `0 ${SPACE.md}px` }}><LoadingState variant="list" rows={6} label="Loading the event log" /></div>}
        >
        {() => (
        <NamedTable<EventOutboxRecord>
          label="Event log"
          columns={withKeyboardSort(stacked ? narrowColumns : columns)}
          dataSource={filtered}
          rowKey="id"
          loading={loading && !autoRefresh}
          size="small"
          tableLayout="fixed"
          showSorterTooltip={false}
          scroll={stacked ? undefined : { x: TABLE_MIN_WIDTH }}
          onChange={onTableChange}
          expandable={{
            // Per-endpoint delivery state: which webhook URL or Slack channel
            // accepted the event, and why the others failed.
            // An accessible name for the expand column's header cell.
            columnTitle: <span className="sr-only">Details</span>,
            rowExpandable: (row) => (row.deliveries?.length ?? 0) > 0,
            expandedRowRender: (row) => <EndpointDeliveries deliveries={row.deliveries} />,
          }}
          locale={{
            // While loading the Table's own spinner overlay provides the motion;
            // a static "Loading..." underneath it just reads as a dead label.
            emptyText: loading ? (
              ' '
            ) : status === 'all' && !filter ? (
              <EmptyState
                compact
                icon={<InboxOutlined />}
                title="The proxy recorded no object events yet"
                hint={RECORDS_HINT}
              />
            ) : (
              <EmptyState compact title="No events match this view" hint="Change the search or the status filter." />
            ),
          }}
          pagination={{
            locale: PAGER_LOCALE,
            current: page,
            pageSize,
            total,
            showSizeChanger: true,
            pageSizeOptions: PAGE_SIZE_OPTIONS.map(String),
            size: 'small',
            showTotal: (value, range) => `${range[0]}-${range[1]} of ${value}`,
          }}
        />
        )}
        </QueryState>
      </div>
    </div>
  );
}

function CountPill({
  label,
  value,
  colour,
  active,
  onClick,
}: {
  label: string;
  value: number;
  colour: string;
  active?: boolean;
  onClick?: () => void;
}) {
  // Theme tokens: the CSS variables used before (--border, --card-bg,
  // --accent-blue) are not defined, so the pills had no border or fill.
  const { ACCENT_BLUE, BORDER, BG_CARD } = useColors();
  return (
    <button
      type="button"
      onClick={onClick}
      aria-pressed={active}
      style={{
        display: 'flex',
        alignItems: 'center',
        justifyContent: 'space-between',
        gap: SPACE.xs,
        border: `1px solid ${active ? ACCENT_BLUE : BORDER}`,
        borderRadius: 999,
        padding: `${SPACE.xxs}px ${SPACE.sm}px`,
        background: active ? tint(ACCENT_BLUE, 12) : BG_CARD,
        cursor: 'pointer',
        fontFamily: 'var(--font-ui)',
      }}
    >
      <Text type="secondary" style={{ fontSize: 12 }}>{label}</Text>
      <Tag color={colour} style={{ marginInlineEnd: 0 }}>{value}</Tag>
    </button>
  );
}

/** Read-only list of one event's per-endpoint delivery state. */
function EndpointDeliveries({ deliveries }: { deliveries: EndpointDelivery[] }) {
  return (
    <div style={{ display: 'grid', gap: 4, padding: '4px 8px' }}>
      {deliveries.map((d) => (
        <div key={d.endpoint_id} style={{ display: 'flex', gap: 8, alignItems: 'baseline', minWidth: 0 }}>
          <Tag color={d.status === 'delivered' ? 'success' : 'error'}>{d.status}</Tag>
          <Text style={{ fontSize: 12, flexShrink: 0 }} title={`endpoint id ${d.endpoint_id}`}>
            {d.label ?? 'endpoint no longer configured'}
          </Text>
          <Text type="secondary" style={{ fontSize: 11, flexShrink: 0 }}>
            {d.attempts} attempt{d.attempts === 1 ? '' : 's'} · {fmtRelative(d.updated_at)}
          </Text>
          {d.last_error && (
            <Text
              type="danger"
              title={d.last_error}
              style={{ fontSize: 11, overflow: 'hidden', textOverflow: 'ellipsis', whiteSpace: 'nowrap' }}
            >
              {d.last_error}
            </Text>
          )}
        </div>
      ))}
    </div>
  );
}
