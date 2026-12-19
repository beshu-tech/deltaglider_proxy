import { useMemo, useState } from 'react';
import type { AuditEntry } from '../adminApi';
import { BREAKPOINT } from '../components/shared-styles';
import { useSessionExpiredOn } from '../hooks/useSessionExpiredOn';
import { withParams } from '../nextUi';
import { useAuditLog } from '../queries/audit';
import { useIsNarrow } from '../useIsNarrow';
import { auditUser } from '../auditWords';
import { relativeTime } from '../utils';
import { BoxedGroup, SelectRow, SwitchRow } from '../kit/BoxedList';
import { Button } from '../kit/Button';
import { DataTable, type Column } from '../kit/DataTable';
import { NO_VALUE } from '../kit/logic';
import { LoadingState, Placeholder } from '../kit/StatePage';
import { StatusText } from '../kit/Status';
import { FilterField, ListHead, LoadFailed } from './ListParts';
import { settingsHref } from './settingsNav';
import { AUDIT_KINDS, auditExtra, auditSortValue, auditWhat, auditWhatTitle, isRefusal, parseAuditQuery, visibleAudit, type AuditColumn, type AuditKind } from './auditView';
import { formatDateTime } from '../dateTime';
import { identifierWords } from '../words';

interface PageProps {
  search: string;
  navigate: (url: string, opts?: { replace?: boolean }) => void;
  onSessionExpired: () => void;
}

const LIST_HREF = settingsHref({ page: 'audit' });
/** Quick enough to see one's own click arrive; React Query does not poll a hidden tab. */
const POLL_MS = 3000;

/** Settings › Audit Log: the recent entries of the in-memory audit ring, read-only. */
export function AuditLogList({ search, navigate, onSessionExpired }: PageProps) {
  const [auto, setAuto] = useState(false);
  const audit = useAuditLog(auto ? POLL_MS : false);
  useSessionExpiredOn(audit.error, onSessionExpired);
  const phone = useIsNarrow(BREAKPOINT.phone);
  const { q, sort, kind } = parseAuditQuery(search);
  const all = useMemo(() => audit.data?.entries ?? [], [audit.data]);
  const rows = useMemo(() => visibleAudit(all, q, sort, kind), [all, q, sort, kind]);
  // Two entries can match in every field: the place in the ring tells them apart.
  const keys = useMemo(() => new WeakMap(all.map((e, i) => [e, String(i)])), [all]);
  // Relative times follow the last load, not a ticking clock.
  const now = audit.dataUpdatedAt || Date.now();

  const setQuery = (next: { q?: string; sort?: typeof sort; kind?: AuditKind }) => {
    const k = next.kind ?? kind;
    navigate(withParams(LIST_HREF, { q: (next.q ?? q) || null, sort: auditSortValue(next.sort ?? sort) || null, class: k === 'all' ? null : k }), { replace: true });
  };

  const action = (e: AuditEntry) => (isRefusal(e.action) ? <StatusText tone="bad">{identifierWords(e.action)}</StatusText> : e.action ? identifierWords(e.action) : NO_VALUE);
  const when = (e: AuditEntry) => (
    <span className="next-quiet" title={formatDateTime(e.timestamp)}>{relativeTime(e.timestamp, { now })}</span>
  );
  // A block in the grow column, so a long job or path is cut to the cell instead of widening the table.
  const what = (e: AuditEntry) => (
    <span className="next-lines">
      <span className="next-quiet kit-mono kit-truncate" data-truncate="" title={auditWhatTitle(e) || NO_VALUE}>{auditWhat(e) || NO_VALUE}</span>
      {auditExtra(e).length > 0 && <span className="next-quiet kit-mono kit-truncate" data-truncate="" title={auditExtra(e).join(' · ')}>{auditExtra(e).join(' · ')}</span>}
    </span>
  );

  const columns: Column<AuditEntry, AuditColumn | 'what'>[] = phone
    ? [
        {
          id: 'action',
          label: 'Action',
          sortable: true,
          grow: true,
          render: (e) => (
            <span className="next-lines">
              <span className="kit-truncate" data-truncate="" title={e.action}>{action(e)}</span>
              <span className="next-quiet kit-truncate" data-truncate="" title={[auditUser(e), auditWhatTitle(e)].filter(Boolean).join(' · ')}>
                {[auditUser(e), auditWhat(e)].filter(Boolean).join(' · ')}
              </span>
            </span>
          ),
        },
        { id: 'time', label: 'Time', sortable: true, align: 'end', render: when },
      ]
    : [
        { id: 'time', label: 'Time', sortable: true, render: when },
        { id: 'action', label: 'Action', sortable: true, render: (e) => <span className="kit-mono">{action(e)}</span> },
        {
          id: 'user',
          label: 'User',
          sortable: true,
          render: (e) => (
            <span className="next-lines">
              <span className={`kit-truncate next-cell-text${e.user ? '' : ' next-quiet'}`} data-truncate="" title={auditUser(e)}>{auditUser(e)}</span>
              <span className="next-quiet kit-mono kit-truncate next-cell-text" data-truncate="" title={e.ua ? `${e.ip} · ${e.ua}` : e.ip || NO_VALUE}>{e.ip || NO_VALUE}</span>
            </span>
          ),
        },
        { id: 'what', label: 'What', grow: true, render: what },
      ];

  let content;
  if (audit.isLoading) content = <LoadingState label="Loading the audit log" />;
  else if (!audit.data) content = <LoadFailed title="The Audit Log Cannot Be Loaded" error={audit.error} onRetry={() => void audit.refetch()} />;
  else if (all.length === 0)
    content = (
      <Placeholder
        icon="empty"
        title="No Audit Entries"
        description="The log records sign-ins, changes to users, groups and settings, job actions, key and password changes, and refused requests"
      />
    );
  else
    content = (
      <>
        <FilterField label="Filter entries" value={q} onChange={(v) => setQuery({ q: v })} />
        {rows.length === 0 ? (
          <Placeholder icon="search" title="No Entries Match" description={q ? `No action, user, address, bucket, path or detail contains “${q}”` : `No entry is of the class ${kind}`} action={<Button onPress={() => setQuery({ q: '', kind: 'all' })}>Clear Filter</Button>} />
        ) : (
          <>
            <DataTable label="Audit entries" columns={columns} rows={rows} rowKey={(e) => keys.get(e) ?? e.timestamp} sort={sort} onSort={(next) => setQuery({ sort: next as typeof sort })} />
            <p className="next-caption next-caption--list">
              {rows.length === all.length ? `${all.length} ${all.length === 1 ? 'entry' : 'entries'}` : `${rows.length} of ${all.length} entries`}
            </p>
          </>
        )}
      </>
    );

  return (
    <>
      <ListHead title="Audit Log" path="diagnostics/audit" refreshing={audit.isFetching && !audit.isLoading && !auto} onRefresh={() => void audit.refetch()} />
      <div className="next-stack">
        <BoxedGroup caption="The most recent entries, kept in memory: a restart clears them. The proxy log keeps the long-term record">
          <SelectRow title="Class" subtitle="Records: actions of admins and of the proxy. Traffic: S3 requests, failed sign-ins and actions without an admin session" value={kind} onChange={(v) => setQuery({ kind: v })} options={AUDIT_KINDS} />
          <SwitchRow title="Refresh Automatically" subtitle="Every 3 seconds, while this tab is in view" isSelected={auto} onChange={setAuto} />
        </BoxedGroup>
        {content}
      </div>
    </>
  );
}
