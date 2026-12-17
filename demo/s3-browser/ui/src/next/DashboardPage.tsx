import { useEffect, useMemo, useRef, useState } from 'react';
import { fmtNum } from '../components/dashboard/chartDefaults';
import { parsePrometheus } from '../components/dashboard/prometheus';
import { useSessionExpiredOn } from '../hooks/useSessionExpiredOn';
import { useAllUsage } from '../queries/bucketScans';
import { usePrometheusMetrics } from '../queries/metrics';
import { BoxedGroup, EmptyRow, PropertyRow, SwitchRow } from '../kit/BoxedList';
import { AreaChart, MeterRows, type Meter } from '../kit/Chart';
import { LoadingState } from '../kit/StatePage';
import { StatusText, type StatusTone } from '../kit/Status';
import { dashboardFigures, nextSnapshot, usageFigures, type HistoryPoint, type Totals } from './dashboardView';
import { failureText } from './errorText';
import { ListHead, LoadFailed } from './ListParts';
import { formatClockShort } from '../dateTime';

/** The classic dashboard's cadence; React Query does not poll a hidden tab. */
const POLL_MS = 5000;
/** The newest points the charts keep: five minutes at the cadence. */
const MAX_HISTORY = 60;

function toned(tone: StatusTone, text: string) {
  return tone === 'neutral' ? text : <StatusText tone={tone}>{text}</StatusText>;
}

function clock(at: number): string {
  return formatClockShort(at);
}

/** A group of meter rows, or one quiet row that says why there are none. */
function MeterGroup({ title, rows, empty, caption, max, mono = true }: { title: string; rows: Meter[]; empty: string; caption?: string; max?: number; mono?: boolean }) {
  return (
    <BoxedGroup level={2} title={title} caption={caption}>
      {rows.length > 0 ? <MeterRows rows={rows} max={max} mono={mono} /> : <EmptyRow>{empty}</EmptyRow>}
    </BoxedGroup>
  );
}

/** One history point per new scrape; the first one only sets the totals. */
function useHistory(scrape: string | undefined, at: number): HistoryPoint[] {
  const [history, setHistory] = useState<HistoryPoint[]>([]);
  const totals = useRef<Totals | null>(null);
  useEffect(() => {
    if (scrape === undefined || !at) return;
    const next = nextSnapshot(totals.current, parsePrometheus(scrape), at);
    const first = totals.current === null;
    totals.current = next.totals;
    if (!first) setHistory((h) => [...h, next.point].slice(-MAX_HISTORY));
    // One point per scrape: `at` marks a new one.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [at]);
  return history;
}

/** Storage savings from the running counters of `GET /usage`. */
function SavingsGroups() {
  const usage = useAllUsage();
  const figures = useMemo(() => usageFigures(usage.data ?? []), [usage.data]);
  if (usage.isPending) return <LoadingState label="Loading the storage savings" />;
  if (usage.isError)
    return (
      <BoxedGroup level={2} title="Storage Savings">
        <EmptyRow>{failureText(usage.error, 'The usage figures did not load')}</EmptyRow>
      </BoxedGroup>
    );
  if (usage.data === null || figures.buckets.length === 0)
    return (
      <BoxedGroup level={2} title="Storage Savings">
        <EmptyRow>{usage.data === null ? 'Usage figures need the jobs database' : 'No buckets'}</EmptyRow>
      </BoxedGroup>
    );
  return (
    <>
      <BoxedGroup level={2} title="Storage Savings" caption={['From the running counters; a usage scan corrects them', figures.note].filter(Boolean).join('. ')}>
        <PropertyRow label="Saved" value={`${figures.total.saved} (${figures.total.share})`} />
        <PropertyRow label="Stored" value={figures.total.stored} />
        <PropertyRow label="Original Size" value={figures.total.original} />
      </BoxedGroup>
      <MeterGroup title="Savings by Bucket" rows={figures.buckets} max={100} empty="No buckets" mono={false} />
    </>
  );
}

/** The Dashboard: the proxy's health and traffic from `/_/metrics`, and the storage savings. */
export function DashboardView({ version, onSessionExpired }: { version?: string; onSessionExpired: () => void }) {
  const [auto, setAuto] = useState(true);
  const metrics = usePrometheusMetrics(auto ? POLL_MS : false);
  useSessionExpiredOn(metrics.error, onSessionExpired);
  const history = useHistory(metrics.data, metrics.dataUpdatedAt);
  // The uptime follows the last scrape, not a ticking clock.
  const f = useMemo(() => dashboardFigures(parsePrometheus(metrics.data ?? ''), { now: metrics.dataUpdatedAt, version }), [metrics.data, metrics.dataUpdatedAt, version]);
  const refetch = () => void metrics.refetch();

  const head = (
    <ListHead title="Dashboard" path="dashboard" refreshing={metrics.isFetching && !metrics.isPending && !auto} onRefresh={refetch}>
      {f.caption && <p className="next-caption">{f.caption}</p>}
    </ListHead>
  );
  if (metrics.isPending)
    return (
      <>
        {head}
        <LoadingState label="Loading the metrics" />
      </>
    );
  // A failed refetch keeps the last figures on screen.
  if (metrics.data === undefined)
    return (
      <>
        {head}
        <LoadFailed title="The Metrics Cannot Be Loaded" error={metrics.error} onRetry={refetch} />
      </>
    );

  const labels = history.map((p) => clock(p.at));
  const waiting = history.length < 2;
  const recent = waiting ? (
    <EmptyRow>Waiting for data: the charts start after two more samples</EmptyRow>
  ) : (
    <>
      {history.some((p) => p.requests > 0) ? (
        <>
          <AreaChart title="Requests" labels={labels} series={[{ name: 'Requests', values: history.map((p) => p.requests) }]} format={fmtNum} />
          <AreaChart title="Average Latency" labels={labels} series={[{ name: 'Average latency', values: history.map((p) => p.latencyMs) }]} format={(n) => `${n.toFixed(1)} ms`} />
        </>
      ) : (
        <EmptyRow>No requests in this window</EmptyRow>
      )}
      {history.some((p) => p.hits + p.misses > 0) ? (
        <AreaChart
          title="Cache Lookups"
          labels={labels}
          series={[
            { name: 'Hits', values: history.map((p) => p.hits) },
            { name: 'Misses', values: history.map((p) => p.misses), tone: 'destructive' },
          ]}
          format={fmtNum}
        />
      ) : (
        <EmptyRow>No cache lookups in this window</EmptyRow>
      )}
    </>
  );

  return (
    <>
      {head}
      <div className="next-stack">
        <BoxedGroup caption={auto ? 'Every 5 seconds, while this tab is in view' : undefined}>
          <SwitchRow title="Refresh Automatically" isSelected={auto} onChange={setAuto} />
        </BoxedGroup>
        <BoxedGroup level={2} title="Requests" caption="Since the proxy started. Client errors (4xx) are a normal step for many S3 clients">
          <PropertyRow label="Total" value={f.requests.total} />
          <PropertyRow label="Average Latency" value={f.requests.latency} />
          <PropertyRow label="Server Errors" below={f.requests.errors ?? undefined} value={toned(f.requests.errorTone, f.requests.errorRate)} />
          <PropertyRow label="Client Errors" value={f.requests.clientErrors} />
          <PropertyRow label="Peak Memory" value={f.memory} />
        </BoxedGroup>
        <BoxedGroup level={2} title="Recent Activity" caption="Each point is the change between two samples, kept in this tab only">
          {recent}
        </BoxedGroup>
        <MeterGroup title="Responses by Status" rows={f.statuses} empty="No requests since the proxy started" />
        <BoxedGroup level={2} title="Reference Cache">
          <MeterRows rows={[{ name: 'Use', detail: f.cache.used, value: f.cache.utilizationRatio, text: f.cache.utilization, tone: f.cache.utilizationTone }]} max={1} />
          <PropertyRow label="Hit Rate" below={`${f.cache.lookups}. ${f.cache.hitHint}`} value={toned(f.cache.hitTone, f.cache.hitRate)} />
          <PropertyRow label="Entries" below={f.cache.perEntry} value={f.cache.entries} />
        </BoxedGroup>
        <SavingsGroups />
        <BoxedGroup level={2} title="Delta Codec">
          <PropertyRow label="Average Encode" below={f.codec.encodes} value={f.codec.encode} />
          <PropertyRow label="Average Decode" below={f.codec.decodes} value={f.codec.decode} />
          <PropertyRow label="Average Compression" below="The delta size as a share of the original; lower saves more" value={f.codec.compression} />
          <PropertyRow label="Free Codec Slots" below={f.codec.slotsTone === 'bad' ? 'None free: new requests can fail with 503' : undefined} value={toned(f.codec.slotsTone, f.codec.slots)} />
        </BoxedGroup>
        <MeterGroup title="Storage Decisions" rows={f.decisions} empty="No uploads since the proxy started" />
        <MeterGroup title="Compression Ratios" rows={f.compression} empty="No deltas since the proxy started" caption="Deltas by their size as a share of the original" />
        <MeterGroup title="Requests by Operation" rows={f.operations} empty="No requests since the proxy started" />
        <MeterGroup title="Latency" rows={f.latency} empty="No requests since the proxy started" caption="Requests by how long they took" />
        <BoxedGroup level={2} title="Transfer Sizes" caption="Only requests and responses with a Content-Length">
          <PropertyRow label="Average Upload" below={f.sizes.uploads} value={f.sizes.upload} />
          <PropertyRow label="Average Download" below={f.sizes.downloads} value={f.sizes.download} />
        </BoxedGroup>
        {f.auth && (
          <BoxedGroup level={2} title="Authentication" caption="SigV4 checks since the proxy started">
            <PropertyRow label="Accepted" value={f.auth.accepted} />
            <PropertyRow label="Rejected" value={toned(f.auth.rejectedTone, f.auth.rejected)} />
            <MeterRows rows={f.auth.reasons} mono />
          </BoxedGroup>
        )}
      </div>
    </>
  );
}
