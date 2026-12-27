import { useMemo, useState } from 'react';
import { deliveryStateOf, type EventOutboxRecord } from '../adminApi';
import { BREAKPOINT } from '../components/shared-styles';
import { isSessionExpired } from '../errorHandling';
import { useSessionExpiredOn } from '../hooks/useSessionExpiredOn';
import { withParams } from '../nextUi';
import { useEventOutboxPage, usePurgeFailedEvents, useRequeueEvent, useRequeueEvents } from '../queries/eventOutbox';
import { useIsNarrow } from '../useIsNarrow';
import { ActionRow, BoxedGroup, EmptyRow, PropertyRow, SelectRow, SwitchRow } from '../kit/BoxedList';
import { Button } from '../kit/Button';
import { DataTable, type Column } from '../kit/DataTable';
import { Dialog } from '../kit/Dialog';
import { LoadingState, Placeholder } from '../kit/StatePage';
import { StatusText } from '../kit/Status';
import { useToast } from '../kit/toastContext';
import { failureSentence } from './errorText';
import { FilterField, ListHead, LoadFailed } from './ListParts';
import { settingsHref } from './settingsNav';
import { usePageWrites } from './useSettingWrite';
import {
  attemptsText,
  deliveryText,
  eventDestinationLines,
  eventLogParams,
  eventLogRequest,
  eventStatus,
  filterEvents,
  lastPage,
  nextStep,
  occurred,
  pageCaption,
  parseEventLogQuery,
  purgeText,
  statusChoices,
  type EventColumn,
  type EventLogQuery,
  type StatusFilter,
} from './eventLogView';
import { formatDateTime } from '../dateTime';
import PathText from '../components/PathText';

interface PageProps {
  search: string;
  navigate: (url: string, opts?: { replace?: boolean }) => void;
  onSessionExpired: () => void;
}

const LIST_HREF = settingsHref({ page: 'events' });
const POLL_MS = 3000;
const NO_COUNTS = { pending: 0, in_progress: 0, delivered: 0, failed: 0, not_sent: 0 };

/** Settings › Event Log: the object events the proxy queued for delivery, a server page at a time; failed ones can be requeued or deleted. */
export function EventLogList({ search, navigate, onSessionExpired }: PageProps) {
  const toast = useToast();
  const [auto, setAuto] = useState(false);
  const view = parseEventLogQuery(search);
  const outbox = useEventOutboxPage(eventLogRequest(view), auto ? POLL_MS : false);
  useSessionExpiredOn(outbox.error, onSessionExpired);
  const requeueOne = useRequeueEvent();
  const requeueMany = useRequeueEvents();
  const purge = usePurgeFailedEvents();
  const page = usePageWrites(onSessionExpired);
  const phone = useIsNarrow(BREAKPOINT.phone);
  // Below the shell width the Occurred column goes: its text joins the line under the path, so the path keeps the room.
  const compact = useIsNarrow(BREAKPOINT.shell);
  const [running, setRunning] = useState<number | 'page' | null>(null);
  const [purging, setPurging] = useState(false);
  const [detail, setDetail] = useState<number | null>(null);
  const loaded = useMemo(() => outbox.data?.rows ?? [], [outbox.data]);
  const rows = useMemo(() => filterEvents(loaded, view.q), [loaded, view.q]);
  const counts = outbox.data?.counts ?? NO_COUNTS;
  const total = outbox.data?.total ?? 0;
  const failedHere = rows.filter((r) => r.status === 'failed').map((r) => r.id);
  const now = outbox.dataUpdatedAt || Date.now();
  const detailRow = detail === null ? undefined : loaded.find((r) => r.id === detail);
  const destinations = detailRow ? eventDestinationLines(detailRow, now) : [];

  const go = (next: Partial<EventLogQuery>) => navigate(withParams(LIST_HREF, eventLogParams({ ...view, ...next })), { replace: true });

  /** A write from a row or a group row: a toast says what happened, or why not with Retry. One at a time. */
  const write = async (what: number | 'page', work: () => Promise<string>, failText: string) => {
    if (running !== null) return;
    setRunning(what);
    let done = '';
    const ok = await page.run(async () => void (done = await work()), { failText, retry: () => void write(what, work, failText) });
    setRunning(null);
    if (ok) toast({ title: done });
  };
  const requeue = (r: EventOutboxRecord) =>
    write(r.id, async () => (await requeueOne.mutateAsync(r.id), `Event ${r.id} requeued`), 'The proxy did not requeue the event');
  const requeuePage = () => {
    const ids = failedHere;
    return write(
      'page',
      async () => {
        const n = (await requeueMany.mutateAsync(ids)).requeued;
        return n === 1 ? '1 failed event requeued' : `${n.toLocaleString('en-US')} failed events requeued`;
      },
      'The proxy did not requeue the failed events',
    );
  };
  const purgeFailed = async (): Promise<string | null> => {
    try {
      const n = (await purge.mutateAsync()).purged;
      setPurging(false);
      toast({ title: n === 1 ? '1 failed event deleted' : `${n.toLocaleString('en-US')} failed events deleted` });
      return null;
    } catch (e) {
      if (!isSessionExpired(e)) return failureSentence(e, 'The proxy did not delete the failed events');
      onSessionExpired();
      return null;
    }
  };

  const status = (r: EventOutboxRecord) => {
    const s = eventStatus(r);
    return (
      <span className="next-lines" title={r.claimed_by ? `${attemptsText(r)} · claimed by ${r.claimed_by}` : attemptsText(r)}>
        <StatusText tone={s.tone}>{s.text}</StatusText>
        {compact && <span className="next-quiet">{nextStep(r, now)}</span>}
        {r.last_error ? (
          <span className={phone ? 'next-quiet next-wrap' : 'next-quiet kit-truncate next-cell-text'} data-truncate="" title={r.last_error}>{r.last_error}</span>
        ) : (
          <span className="next-quiet">{attemptsText(r)}</span>
        )}
      </span>
    );
  };
  const object = (r: EventOutboxRecord) => (
    <span className="next-lines">
      <PathText className="kit-mono" text={`${r.bucket}/${r.key}`} />
      <span className={phone ? 'next-quiet next-wrap' : 'next-quiet kit-truncate'} data-truncate="" title={`${r.kind} · ${r.source}`}>{compact ? `${r.kind} · ${occurred(r, now)}` : r.kind}</span>
    </span>
  );

  const columns: Column<EventOutboxRecord, EventColumn | 'action'>[] = [
    { id: 'key', label: 'Object', sortable: true, grow: true, render: object },
    { id: 'status', label: 'Status', sortable: true, render: status },
    ...(compact
      ? []
      : [
          {
            id: 'occurred_at' as const,
            label: 'Occurred',
            sortable: true,
            render: (r: EventOutboxRecord) => (
              <span className="next-lines" title={formatDateTime(r.occurred_at * 1000)}>
                <span>{occurred(r, now)}</span>
                <span className="next-quiet">{nextStep(r, now)}</span>
              </span>
            ),
          },
        ]),
    {
      id: 'action',
      label: 'Actions',
      labelHidden: true,
      control: true,
      render: (r) => (
        <span className="next-cell-buttons">
          {r.deliveries.length > 0 && <Button onPress={() => setDetail(r.id)}>Destinations</Button>}
          {r.status === 'failed' && <Button onPress={() => void requeue(r)} isPending={running === r.id}>{running === r.id ? 'Requeueing…' : 'Requeue'}</Button>}
        </span>
      ),
    },
  ];

  const filtered = view.q.trim() !== '' || view.status !== 'all';
  // No event at all: no status to pick and nothing failed to act on.
  const empty = outbox.data !== undefined && total === 0 && !filtered;
  let content;
  if (outbox.isLoading) content = <LoadingState label="Loading the event log" />;
  else if (!outbox.data) content = <LoadFailed title="The Event Log Cannot Be Loaded" error={outbox.error} onRetry={() => void outbox.refetch()} />;
  else if (empty)
    content = <Placeholder icon="empty" title="No Events" description="The proxy records object events only while event delivery or replication is on" />;
  else
    content = (
      <>
        <FilterField label="Filter this page" value={view.q} onChange={(v) => go({ q: v })} />
        {rows.length === 0 ? (
          <Placeholder
            icon="search"
            title="No Events Match"
            description={view.q ? `No event on this page matches “${view.q}”` : 'No event has this status'}
            action={<Button onPress={() => go({ q: '', status: 'all', page: 1 })}>Clear Filters</Button>}
          />
        ) : (
          <DataTable stack label="Events" columns={columns} rows={rows} rowKey={(r) => String(r.id)} sort={view.sort} onSort={(next) => go({ sort: next as EventLogQuery['sort'], page: 1 })} />
        )}
        <nav className="next-pager" aria-label="Pages">
          <Button onPress={() => go({ page: view.page - 1 })} isDisabled={view.page <= 1}>Previous Page</Button>
          <span className="next-caption" aria-live="polite">{pageCaption(view.page, loaded.length, total)}</span>
          <Button onPress={() => go({ page: view.page + 1 })} isDisabled={view.page >= lastPage(total)}>Next Page</Button>
        </nav>
      </>
    );

  const delivery = outbox.data ? deliveryText(deliveryStateOf(outbox.data)) : null;
  return (
    <>
      <ListHead title="Event Log" path="integrations/event-outbox" refreshing={outbox.isFetching && !outbox.isLoading && !auto} onRefresh={() => void outbox.refetch()}>
        {delivery && <p className="next-caption"><StatusText tone={delivery.tone}>{delivery.text}</StatusText></p>}
      </ListHead>
      <div className="next-stack">
        <BoxedGroup>
          {!empty && <SelectRow<StatusFilter> title="Status" value={view.status} onChange={(s) => go({ status: s, page: 1 })} options={statusChoices(counts)} />}
          <SwitchRow title="Refresh Automatically" subtitle="Every 3 seconds, while this tab is in view" isSelected={auto} onChange={setAuto} />
        </BoxedGroup>
        {content}
        {!empty && (
          <BoxedGroup level={2} title="Failed Events" caption="A failed event used up its retries. Requeue it after the target works again">
            <ActionRow
              label={running === 'page' ? 'Requeueing…' : failedHere.length > 0 ? `Requeue ${failedHere.length} Failed on This Page` : 'Requeue Failed on This Page'}
              isDisabled={failedHere.length === 0}
              onPress={() => void requeuePage()}
            />
            <ActionRow label="Delete Failed Events…" destructive isDisabled={counts.failed === 0} onPress={() => setPurging(true)} />
          </BoxedGroup>
        )}
      </div>
      {detailRow && (
        <Dialog isOpen title={`Destinations of Event ${detailRow.id}`} onCancel={() => setDetail(null)}>
          <p className="next-caption">{`${detailRow.bucket}/${detailRow.key}`}</p>
          <BoxedGroup>
            {destinations.map((d) => (
              <PropertyRow key={d.id} label={d.name} value={<StatusText tone={d.tone}>{d.status}</StatusText>} below={d.text} />
            ))}
            {destinations.length === 0 && <EmptyRow>No destination has tried this event</EmptyRow>}
          </BoxedGroup>
        </Dialog>
      )}
      <Dialog
        isOpen={purging}
        title={purgeText(counts.failed).title}
        actionLabel="Delete Failed Events"
        busyLabel="Deleting…"
        destructive
        target={{ kind: 'Event Log', name: `${counts.failed.toLocaleString('en-US')} failed ${counts.failed === 1 ? 'event' : 'events'}` }}
        onCancel={() => setPurging(false)}
        onAction={purgeFailed}
      >
        <p>{purgeText(counts.failed).text}</p>
      </Dialog>
    </>
  );
}
