/**
 * LogsPanel — Diagnostics → Logs.
 *
 * A live, filterable view of the proxy's operational logs (the in-memory log
 * ring + SSE tail behind `src/logs.rs`). Closes the "SSH and grep stdout" loop
 * that made the CI-403 incident slow to diagnose:
 *
 *   * Backlog: the recent ring (newest first), server-side filtered by level /
 *     target / text.
 *   * Follow (live tail): an SSE stream (`/logs/stream`) prepends new entries as
 *     they happen, matching the same filters. The lines and the restart check
 *     (`boot_id`) are those of the new page (next/useLogTail).
 *   * Virtualized list (@tanstack/react-virtual) so a 2000-row + live-appending
 *     view stays smooth. Click a row (or press Enter on it) to wrap the whole
 *     line (the caret on each row says so), or turn on "Wrap lines" for all;
 *     line and list its structured fields, one per line.
 *
 * Captured at INFO+ by default (DGP_LOG_RING_LEVEL). Read-only, per-instance,
 * bounded — a triage convenience, not a log store.
 */
import { useEffect, useMemo, useRef, useState, type KeyboardEvent } from 'react';
import { useDebounced } from '../hooks/useDebounced';
import { Typography, Input, Button, Tag, Select, Space, Switch } from 'antd';
import { DownOutlined, ReloadOutlined, RightOutlined, SearchOutlined } from '@ant-design/icons';
import { useVirtualizer } from '@tanstack/react-virtual';
import { useColors } from '../ThemeContext';
import { noun, relativeTime } from '../utils';
import { EmptyState, ErrorState } from './StatePlaceholders';
import type { LogEntry, LogFilters } from '../adminApi';
import { countText, shownLines, streamText } from '../next/logsView';
import { useLogTail } from '../next/useLogTail';
import { isSessionExpired } from '../errorHandling';
import { CARD_RADIUS, contentColumn, CONTENT_WIDE, SPACE } from './shared-styles';
import { activateOnKey } from '../keyboard';
import { rovingTarget } from '../rovingList';
import { formatDateTime } from '../dateTime';

const { Text } = Typography;
const NO_OP = () => {};
const FILTER_DEBOUNCE_MS = 300;

interface Props {
  onSessionExpired?: () => void;
}

function levelColour(level: string): string {
  switch (level.toUpperCase()) {
    case 'ERROR':
      return 'red';
    case 'WARN':
      return 'orange';
    case 'INFO':
      return 'blue';
    case 'DEBUG':
      return 'default';
    case 'TRACE':
      return 'purple';
    default:
      return 'default';
  }
}

/** Stable identity of a log line across prepends (an index moves when the
 *  live tail adds lines on top; `seq` starts again with a new proxy process). */
function lineKey(bootId: string | null, e: LogEntry): string {
  return `${bootId ?? ''}:${e.seq}`;
}

export default function LogsPanel({ onSessionExpired }: Props) {
  const c = useColors();
  const [level, setLevel] = useState<string | undefined>(undefined);
  const [target, setTarget] = useState('');
  const [q, setQ] = useState('');
  const [follow, setFollow] = useState(false);
  const [now, setNow] = useState(new Date());
  // Lines the user opened: the whole message wraps and the fields show.
  const [expanded, setExpanded] = useState<Set<string>>(() => new Set());
  // "Wrap lines": every line shows in full (UX harvest D61: a cut line
  // had no visible way to read its end).
  const [wrapAll, setWrapAll] = useState(false);
  const toggleLine = (key: string) =>
    setExpanded((prev) => {
      const next = new Set(prev);
      if (next.has(key)) next.delete(key);
      else next.add(key);
      return next;
    });

  // Typing in target/q must not fire a backlog fetch + SSE reconnect per
  // keystroke: the text filters feed `filters` only after a pause.
  const debouncedTarget = useDebounced(target, FILTER_DEBOUNCE_MS);
  const debouncedQ = useDebounced(q, FILTER_DEBOUNCE_MS);
  const filters: LogFilters = useMemo(
    () => ({ level, target: debouncedTarget || undefined, q: debouncedQ || undefined }),
    [level, debouncedTarget, debouncedQ],
  );

  // The lines, the stream and the restart check are the ones of the new page (useLogTail).
  const tail = useLogTail(filters, follow, setFollow, onSessionExpired ?? NO_OP);
  const entries = shownLines(tail.state);
  const loadBacklog = () => void tail.refresh();
  // No lines at all: ONE error state in the log box (UX harvest D17).
  const failed = Boolean(tail.error) && !isSessionExpired(tail.error) && !tail.state.loaded;
  const streamNote = streamText(tail.stream);
  const notes = countText(tail.state).slice(1);

  // Tick "time ago" once a second.
  useEffect(() => {
    const id = window.setInterval(() => setNow(new Date()), 1000);
    return () => window.clearInterval(id);
  }, []);

  const parentRef = useRef<HTMLDivElement>(null);
  // One tab stop for the lines: the arrow keys, Home, End, Page Up and Page Down move between them.
  const [current, setCurrent] = useState<string | null>(null);
  const [focusAt, setFocusAt] = useState<number | null>(null);
  const rowVirtualizer = useVirtualizer({
    count: entries.length,
    getScrollElement: () => parentRef.current,
    estimateSize: () => 30,
    overscan: 12,
    getItemKey: (i) => lineKey(tail.state.bootId, entries[i]),
  });
  const virtualItems = rowVirtualizer.getVirtualItems();
  // The row that holds the tab stop: the last one focused while it is listed and drawn, else the first drawn.
  const currentAt = current === null ? -1 : entries.findIndex((e) => lineKey(tail.state.bootId, e) === current);
  const stopAt = virtualItems.some((v) => v.index === currentAt) ? currentAt : (virtualItems[0]?.index ?? 0);
  const onRowKeys = (ev: KeyboardEvent<HTMLElement>) => {
    if (ev.altKey || ev.ctrlKey || ev.metaKey) return;
    const at = Number((ev.target as HTMLElement).closest<HTMLElement>('[data-index]')?.dataset.index);
    if (!Number.isFinite(at) || (ev.target as HTMLElement).closest('[data-index]') !== ev.target) return;
    const to = rovingTarget(ev.key, at, entries.length);
    if (to === null) return;
    ev.preventDefault();
    rowVirtualizer.scrollToIndex(to);
    setCurrent(lineKey(tail.state.bootId, entries[to]));
    setFocusAt(to);
  };
  // A row that is not drawn yet (a jump by Page or End) is focused once it is.
  useEffect(() => {
    if (focusAt === null) return;
    const row = parentRef.current?.querySelector<HTMLElement>(`[data-index="${focusAt}"]`);
    if (row) {
      row.focus();
      setFocusAt(null);
    }
  }, [focusAt, virtualItems]);

  return (
    <div
      style={{
        ...contentColumn(CONTENT_WIDE),
        boxSizing: 'border-box',
        display: 'flex',
        flexDirection: 'column',
        flex: '1 1 0',
        minHeight: 0,
        gap: SPACE.sm,
      }}
    >
      <Space wrap style={{ flexShrink: 0 }}>
        <Select
          aria-label="Minimum level"
          value={level ?? 'all'}
          onChange={(v) => setLevel(v === 'all' ? undefined : v)}
          style={{ width: 110 }}
          options={[
            { value: 'all', label: 'All levels' },
            { value: 'error', label: 'Error' },
            { value: 'warn', label: 'Warn+' },
            { value: 'info', label: 'Info+' },
            { value: 'debug', label: 'Debug+' },
          ]}
        />
        <Input
          aria-label="Target (module)"
          placeholder="target (module)…"
          value={target}
          onChange={(e) => setTarget(e.target.value)}
          style={{ width: 200 }}
          allowClear
        />
        <Input
          aria-label="Search message and fields"
          prefix={<SearchOutlined />}
          placeholder="search message + fields…"
          value={q}
          onChange={(e) => setQ(e.target.value)}
          style={{ width: 240 }}
          allowClear
        />
        <Button icon={<ReloadOutlined />} onClick={loadBacklog} disabled={follow}>
          Refresh
        </Button>
        <Space size={4}>
          <Switch id="logs-follow" checked={follow} onChange={tail.setFollow} />
          <label htmlFor="logs-follow"><Text type="secondary">Follow</Text></label>
        </Space>
        <Space size={4}>
          <Switch id="logs-wrap" checked={wrapAll} onChange={setWrapAll} />
          <label htmlFor="logs-wrap"><Text type="secondary">Wrap lines</Text></label>
        </Space>
        <Text type="secondary">{entries.length} {noun(entries.length, 'line')}</Text>
      </Space>

      {streamNote && <Text type="warning" role="status">{streamNote}</Text>}

      <div
        ref={parentRef}
        data-scroll-x
        style={{
          flex: 1,
          overflow: 'auto',
          border: `1px solid ${c.BORDER}`,
          borderRadius: CARD_RADIUS,
          fontFamily: 'var(--font-mono)',
          fontSize: 12,
        }}
      >
        {/* A filter with no match left only an empty box (UX harvest C57). */}
        {failed && <ErrorState error={tail.error} what="the logs" onRetry={loadBacklog} />}
        {entries.length === 0 && tail.state.loaded && (
          <EmptyState
            icon={<SearchOutlined />}
            {...emptyLogCopy(debouncedQ, debouncedTarget, level)}
          />
        )}
        <div
          style={{ height: rowVirtualizer.getTotalSize(), position: 'relative', width: '100%' }}
          onKeyDown={onRowKeys}
          onFocus={(ev) => {
            const at = Number((ev.target as HTMLElement).closest<HTMLElement>('[data-index]')?.dataset.index);
            if (Number.isFinite(at) && entries[at]) setCurrent(lineKey(tail.state.bootId, entries[at]));
          }}
        >
          {virtualItems.map((vi) => {
            const e = entries[vi.index];
            const hasFields = e.fields && Object.keys(e.fields).length > 0;
            const key = lineKey(tail.state.bootId, e);
            const open = wrapAll || expanded.has(key);
            const fieldText = hasFields
              ? Object.entries(e.fields).map(([k, v]) => `${k}=${String(v)}`)
              : [];
            return (
              <div
                key={vi.key}
                ref={rowVirtualizer.measureElement}
                data-index={vi.index}
                role="button"
                tabIndex={vi.index === stopAt ? 0 : -1}
                aria-expanded={open}
                title={wrapAll ? undefined : open ? 'Click to collapse' : 'Click to show the full line'}
                onClick={() => !wrapAll && toggleLine(key)}
                onKeyDown={activateOnKey(() => !wrapAll && toggleLine(key))}
                style={{
                  position: 'absolute',
                  top: 0,
                  left: 0,
                  width: '100%',
                  boxSizing: 'border-box',
                  transform: `translateY(${vi.start}px)`,
                  padding: `${SPACE.xxs}px ${SPACE.sm}px`,
                  borderBottom: `1px solid ${c.BORDER}`,
                  display: 'flex',
                  gap: SPACE.xs,
                  alignItems: 'baseline',
                  whiteSpace: open ? 'normal' : 'nowrap',
                  cursor: wrapAll ? 'default' : 'pointer',
                  background: open && !wrapAll ? c.BG_ELEVATED : undefined,
                }}
              >
                {/* The visible affordance: this row opens. */}
                {!wrapAll && (open
                  ? <DownOutlined aria-hidden style={{ fontSize: 10, color: c.TEXT_MUTED, flexShrink: 0 }} />
                  : <RightOutlined aria-hidden style={{ fontSize: 10, color: c.TEXT_MUTED, flexShrink: 0 }} />)}
                <Tag color={levelColour(e.level)} style={{ margin: 0, minWidth: 48, textAlign: 'center' }}>
                  {e.level}
                </Tag>
                <span
                  title={formatDateTime(e.ts)}
                  // Width in `ch` (monospace): the longest relativeTime output,
                  // "23h 59m ago", is 11 characters.
                  style={{ color: c.TEXT_MUTED, width: '11ch', flexShrink: 0, whiteSpace: 'nowrap' }}
                >
                  {relativeTime(e.ts, { now })}
                </span>
                <span style={{ color: c.TEXT_SECONDARY, flexShrink: 0, whiteSpace: 'nowrap' }}>
                  {e.target.replace(/^deltaglider_proxy::/, '')}
                </span>
                {open ? (
                  <span style={{ color: c.TEXT_PRIMARY, minWidth: 0, whiteSpace: 'pre-wrap', overflowWrap: 'anywhere' }}>
                    {e.message}
                    {fieldText.map((f) => (
                      <span key={f} style={{ display: 'block', color: c.TEXT_MUTED }}>
                        {f}
                      </span>
                    ))}
                  </span>
                ) : (
                  <span
                    style={{
                      color: c.TEXT_PRIMARY,
                      minWidth: 0,
                      overflow: 'hidden',
                      textOverflow: 'ellipsis',
                    }}
                  >
                    {e.message}
                    {hasFields && <span style={{ color: c.TEXT_MUTED }}> {fieldText.join(' ')}</span>}
                  </span>
                )}
              </div>
            );
          })}
        </div>
      </div>
      {notes.map((t) => (
        <Text key={t} type="secondary" style={{ flexShrink: 0 }}>
          {t}
        </Text>
      ))}
    </div>
  );
}

/** The empty-list copy: what was asked for, and what to change. */
function emptyLogCopy(q: string, target: string, level: string | undefined): { title: string; hint: string } {
  if (!q && !target && !level) {
    return { title: 'No log lines yet', hint: 'Lines appear here as the proxy writes them.' };
  }
  const parts = ['No log line'];
  if (q) parts.push(`matches "${q}"`);
  if (target) parts.push(`from "${target}"`);
  if (level) parts.push('at this level');
  return {
    title: parts.join(' '),
    hint: 'Change the filters to see more lines. The proxy keeps only the most recent lines in memory.',
  };
}
