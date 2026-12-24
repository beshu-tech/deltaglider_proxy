import { useEffect, useMemo, useRef, useState } from 'react';
import { indexUsage } from '../adminApi';
import { bucketPolicyFor } from '../bucketPolicyLookup';
import { COST_PRESETS, COST_RATE_STORAGE_KEY, parseCostRate } from '../savings';
import { readStorage, writeStorage } from '../safeStorage';
import { useBucketScanQueue } from '../hooks/useBucketScanQueue';
import { fmtNum } from '../components/dashboard/chartDefaults';
import { parsePrometheus } from '../components/dashboard/prometheus';
import { useSessionExpiredOn } from '../hooks/useSessionExpiredOn';
import { useBackends, useDownBackends } from '../queries/backends';
import { useAdminConfig } from '../queries/config';
import { useAllUsage, useInvalidateUsage, useScannableBuckets } from '../queries/bucketScans';
import { useRunList } from '../queries/jobs';
import { usePrometheusMetrics } from '../queries/metrics';
import { BoxedGroup, EmptyRow, LinkRow, PropertyRow, SelectRow } from '../kit/BoxedList';
import { Button } from '../kit/Button';
import { useToast } from '../kit/toastContext';
import { AreaChart, Card, CardGrid, ChartLegend, Columns, MeterRows, Ring, Sparkline, SplitBarRows, StatTile, StatusChips, type Meter } from '../kit/Chart';
import { StatusText, type StatusTone } from '../kit/Status';
import { withParams } from '../nextUi';
import { noun } from '../utils';
import { reachability } from './backendsView';
import { ScanningLine } from './ScanningLine';
import { CADENCES, COUNTER_LEAD, dashboardFigures, liveFigures, nextSnapshot, perSecond, rateText, usageFigures, MAX_HISTORY, WARM_UP_POINTS, type Cadence, type HistoryPoint, type Totals } from './dashboardView';
import { failureText } from './errorText';
import { runHeading, runStartedAtText, runStatusWord, runTimeText } from './jobRunsView';
import { ListHead, LoadFailed } from './ListParts';
import { settingsHref } from './settingsNav';
import { formatClockShort } from '../dateTime';
import { useNow } from '../hooks/useNow';
import { downBackendsSentences, type DownBackend } from '../backendHealth';
import { metricsFreshness } from '../metricsFreshness';

/** The seconds between two scrapes for a cadence choice (React Query does not poll a hidden tab). */
const pollMs = (c: Cadence) => (CADENCES[c] ?? 0) * 1000;
/** The cadence until the first trend points exist, so the charts start in seconds. */
const WARM_UP_MS = 1000;
/** The newest runs the Recent Jobs card lists. */
const RECENT_RUNS = 5;

function toned(tone: StatusTone, text: string) {
  return tone === 'neutral' ? text : <StatusText tone={tone}>{text}</StatusText>;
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

/** A card of meter rows, or one quiet row that says why there are none. */
function MeterCard({ title, rows, empty, caption, max, mono = true, wide }: { title: string; rows: Meter[]; empty: string; caption?: string; max?: number; mono?: boolean; wide?: boolean }) {
  return (
    <Card title={title} caption={caption} list wide={wide}>
      {rows.length > 0 ? <MeterRows rows={rows} max={max} mono={mono} /> : <EmptyRow>{empty}</EmptyRow>}
    </Card>
  );
}

/** When the figures are from, and that the last refresh failed when it did (the proxy is down or the session ended). */
function Freshness({ updatedAt, error, down, notLoaded }: { updatedAt: number; error: unknown; down: DownBackend[]; notLoaded: string }) {
  const now = useNow(1000);
  const f = metricsFreshness(updatedAt, error, now, down, notLoaded);
  if (!f) return null;
  return (
    <p className="next-caption" role={f.stale ? 'alert' : undefined}>
      {f.stale ? <StatusText tone="bad">{f.text}</StatusText> : f.text}
    </p>
  );
}

/** The quiet line of a card with no data, in the card's place of a chart. */
function Quiet({ children }: { children: string }) {
  return <p className="next-board__quiet">{children}</p>;
}

/** The buckets that no scan has measured yet and the scans that run: the figures of `GET /usage` and the scan queue. */
function useSavings(costRate: number, down: DownBackend[]) {
  const toast = useToast();
  const usage = useAllUsage();
  const buckets = useScannableBuckets();
  const config = useAdminConfig();
  const scan = useBucketScanQueue(useInvalidateUsage(), (text) => toast({ title: text }));
  const { seed } = scan;
  // Scans run on the server and go on when this page is gone: the first read joins them again.
  const joined = useRef(false);
  useEffect(() => {
    if (joined.current || !usage.isFetchedAfterMount) return;
    joined.current = true;
    const running = Object.keys(indexUsage(usage.data).running);
    if (running.length > 0) seed(running);
  }, [usage.isFetchedAfterMount, usage.data, seed]);
  const names = buckets.data;
  const running = useMemo(() => new Set([...Object.keys(indexUsage(usage.data).running), ...scan.queue.slice(0, 1)]), [usage.data, scan.queue]);
  const policies = config.data;
  const compressionOff = useMemo(() => new Set((names ?? []).filter((n) => bucketPolicyFor(policies, n)?.compression === false)), [names, policies]);
  // The scan ages count from the last read of the usage figures.
  const now = usage.dataUpdatedAt || Date.now();
  const figures = useMemo(() => usageFigures(names ?? [], usage.data ?? [], running, { now, costRate, compressionOff }), [names, usage.data, running, now, costRate, compressionOff]);
  const problem = usage.isError
    ? failureText(usage.error, 'The usage figures did not load')
    : buckets.isError
      ? failureText(buckets.error, 'The buckets did not load')
      : usage.data === null
        ? 'Usage figures need the jobs database'
        : figures.phase === 'none' && names !== undefined && !usage.isPending
          ? down.length > 0
            ? `The buckets cannot be listed. ${downBackendsSentences(down)}`
            : 'No buckets'
          : null;
  return { pending: usage.isPending || buckets.isPending, problem, figures, scan, loadFailed: usage.isError || buckets.isError };
}

type Savings = ReturnType<typeof useSavings>;

/** The button that scans the buckets with no scan (or all of them), or, while a scan runs, what runs and Stop. */
function ScanControl({ savings }: { savings: Savings }) {
  const { figures, scan } = savings;
  const [head, ...rest] = scan.queue;
  if (head !== undefined)
    return <ScanningLine head={head} waiting={rest.length} onStop={scan.stop} />;
  return (
    <div className="next-hero__scan">
      <Button variant={figures.unscanned > 0 ? 'suggested' : 'normal'} onPress={() => scan.replace(figures.toScan)}>
        {figures.cta}
      </Button>
    </div>
  );
}

function SavingsHero({ savings }: { savings: Savings }) {
  const { pending, problem, figures } = savings;
  // The reason says why nothing is saved, so the note on stored above the original is left out then.
  const caption = [
    figures.estimate
      ? `${figures.unscanned} of ${figures.buckets} ${noun(figures.buckets, 'bucket')} ${figures.unscanned === 1 ? 'is' : 'are'} not scanned. Their sizes come from the running counters, so these figures are an estimate. A scan gives the exact figures`
      : COUNTER_LEAD,
    figures.scans,
    figures.reason ? null : figures.note,
    figures.biggest,
    `The monthly figure counts the saved size ${figures.rate}`,
  ].filter(Boolean).join('. ');
  return (
    <section className="kit-card next-hero" aria-labelledby="next-hero-title">
      <h2 id="next-hero-title" className="kit-card__title">Storage Savings</h2>
      {pending ? (
        <Quiet>Loading the storage savings</Quiet>
      ) : problem ? (
        <Quiet>{problem}</Quiet>
      ) : figures.phase === 'ready' ? (
        <div className="next-hero__ready">
          <p className="next-hero__lead">Ready to measure your savings</p>
          <p className="next-hero__reason">{`DeltaGlider stores versioned artifacts as binary deltas. Scan your ${figures.buckets} ${noun(figures.buckets, 'bucket')} to see how much you really store.`}</p>
          <ScanControl savings={savings} />
        </div>
      ) : (
        <>
          <div className="next-hero__body">
            {figures.reason ? (
              <Ring value={0} quiet>
                <span className="next-hero__none">Nothing saved yet</span>
              </Ring>
            ) : (
              <Ring value={figures.share}>
                <span className="next-hero__share">{figures.total.share}</span>
                <span className="next-hero__unit">saved</span>
              </Ring>
            )}
            <dl className="next-hero__figures">
              <div className="next-figure">
                <dt>Saved</dt>
                <dd>{figures.total.saved}</dd>
              </div>
              <div className="next-figure">
                <dt>Stored</dt>
                <dd>{figures.total.stored}</dd>
              </div>
              <div className="next-figure">
                <dt>Original Size</dt>
                <dd>{figures.total.original}</dd>
              </div>
              <div className="next-figure">
                <dt>Est. Monthly Savings</dt>
                <dd className="next-figure__nowrap"><MoneyPerMonth text={figures.total.monthly} /></dd>
              </div>
              <div className="next-figure next-figure--wide">
                <dt>Contents</dt>
                <dd>{figures.total.contents}</dd>
              </div>
            </dl>
          </div>
          {figures.reason && <p className="next-hero__reason">{figures.reason}</p>}
          <p className="kit-card__caption">{caption}</p>
          <ScanControl savings={savings} />
        </>
      )}
    </section>
  );
}

/** The bars by bucket; with no figures the hero card says why, so this card is left out. */
function BucketBars({ savings }: { savings: Savings }) {
  const { pending, problem, figures } = savings;
  if (pending || problem) return null;
  return (
    <Card
      title="Savings by Bucket"
      wide
      caption={["Each bar is one bucket's original size: the solid part is stored, the light part is saved", figures.more > 0 ? `${figures.more} more ${noun(figures.more, 'bucket')} not shown` : null].filter(Boolean).join('. ')}
    >
      <ChartLegend items={[{ name: 'Stored', tone: 'accent' }, { name: 'Saved', tone: 'soft' }]} />
      <SplitBarRows rows={figures.bars} />
    </Card>
  );
}

/** The buckets with compression off, and what the fleet's own ratio would save on them; with no figures the hero card says why, so this card is left out. */
function OpportunityCard({ savings }: { savings: Savings }) {
  const { pending, problem, figures } = savings;
  if (pending || problem || figures.phase !== 'measured') return null;
  const { opportunity } = figures;
  return (
    <Card
      title="Left on the Table"
      list
      caption={opportunity ? `${opportunity.rows.length} ${noun(opportunity.rows.length, 'bucket')} with compression off. The estimate applies the saving of all buckets to their sizes. Compression is a bucket setting` : 'Every bucket is compressing, or holds under 1 MiB'}
    >
      {opportunity ? (
        <>
          <PropertyRow label="Estimated" value={opportunity.monthly} />
          {opportunity.rows.map((r) => (
            <PropertyRow key={r.name} label={r.name} value={r.text} mono />
          ))}
        </>
      ) : (
        <EmptyRow>Nothing left to compress</EmptyRow>
      )}
    </Card>
  );
}

function BackendsCard() {
  const backends = useBackends();
  const chips = (backends.data?.backends ?? []).map((b) => ({ name: b.name, ...reachability(b.health), href: settingsHref({ page: 'backend', name: b.name }) }));
  return (
    <Card title="Backends" caption="From the proxy's last check of each backend">
      {backends.isPending ? (
        <Quiet>Loading the backends</Quiet>
      ) : backends.isError ? (
        <Quiet>{failureText(backends.error, 'The backends did not load')}</Quiet>
      ) : chips.length === 0 ? (
        <Quiet>No backends</Quiet>
      ) : (
        <StatusChips chips={chips.map((c) => ({ name: c.name, tone: c.tone, text: c.label, href: c.href }))} />
      )}
    </Card>
  );
}

const JOBS_HREF = settingsHref({ page: 'jobs' });

function RecentJobsCard() {
  const runs = useRunList({});
  const rows = (runs.data?.pages ?? []).flatMap((p) => p.runs).slice(0, RECENT_RUNS);
  const now = runs.dataUpdatedAt || Date.now();
  return (
    <Card title="Recent Jobs" list wide>
      {runs.isPending ? (
        <EmptyRow>Loading the jobs</EmptyRow>
      ) : runs.isError ? (
        <EmptyRow>{failureText(runs.error, 'The jobs did not load')}</EmptyRow>
      ) : rows.length === 0 ? (
        <EmptyRow>No jobs have run</EmptyRow>
      ) : (
        rows.map((r) => {
          const status = runStatusWord(r);
          return (
            <LinkRow
              key={r.id}
              href={withParams(JOBS_HREF, { job: String(r.id) })}
              title={runHeading(r)}
              subtitle={
                <>
                  <StatusText tone={status.tone}>{status.text}</StatusText>
                  <span title={runStartedAtText(r) ?? undefined}>{` · ${runTimeText(r, now)}`}</span>
                </>
              }
            />
          );
        })
      )}
      <LinkRow href={JOBS_HREF} title="Show All Jobs" />
    </Card>
  );
}

const CUSTOM = 'custom';

/** The preset that holds `rate`; a rate none holds (another dashboard saved it) is "custom". */
function priceChoice(rate: number): string {
  return COST_PRESETS.some((p) => p.rate === rate) ? String(rate) : CUSTOM;
}

function priceOptions(rate: number) {
  const presets = COST_PRESETS.map((p) => ({ value: String(p.rate), label: `${p.label}: $${p.rate}` }));
  return priceChoice(rate) === CUSTOM ? [...presets, { value: CUSTOM, label: `Other: $${rate}` }] : presets;
}

/** The Dashboard: storage savings, live traffic, disks and backends at a glance; the exact figures below. */
export function DashboardView({ version, onSessionExpired }: { version?: string; onSessionExpired: () => void }) {
  const [cadence, setCadence] = useState<Cadence>('5s');
  const [costRate, setCostRate] = useState(() => parseCostRate(readStorage(COST_RATE_STORAGE_KEY)));
  const chooseRate = (rate: number) => {
    setCostRate(rate);
    writeStorage(COST_RATE_STORAGE_KEY, String(rate));
  };
  const auto = cadence !== 'off';
  const [historySize, setHistorySize] = useState(0);
  // The history only grows, so the fast cadence ends once.
  const metrics = usePrometheusMetrics(auto ? (historySize >= WARM_UP_POINTS ? pollMs(cadence) : WARM_UP_MS) : false);
  useSessionExpiredOn(metrics.error, onSessionExpired);
  const history = useHistory(metrics.data, metrics.dataUpdatedAt);
  if (historySize !== history.length) setHistorySize(history.length);
  const down = useDownBackends();
  const savings = useSavings(costRate, down);
  // The uptime follows the last scrape, not a ticking clock.
  const f = useMemo(() => dashboardFigures(parsePrometheus(metrics.data ?? ''), { now: metrics.dataUpdatedAt, version }), [metrics.data, metrics.dataUpdatedAt, version]);
  const live = useMemo(() => liveFigures(parsePrometheus(metrics.data ?? ''), history, metrics.dataUpdatedAt, CADENCES[cadence]), [metrics.data, metrics.dataUpdatedAt, history, cadence]);
  const refetch = () => void metrics.refetch();

  const head = (
    <ListHead title="Dashboard" path="dashboard" refreshing={metrics.isFetching && !metrics.isPending && !auto} onRefresh={refetch}>
      {f.caption && <p className="next-caption">{f.caption}</p>}
      <Freshness updatedAt={metrics.dataUpdatedAt} error={metrics.error} down={down} notLoaded={savings.loadFailed ? 'Storage Savings' : ''} />
    </ListHead>
  );
  if (metrics.isPending)
    return (
      <>
        {head}
        <Quiet>Loading the metrics</Quiet>
      </>
    );
  // A failed refetch keeps the last figures on screen.
  if (metrics.data === undefined)
    return (
      <>
        {head}
        <LoadFailed title="Metrics Cannot Be Loaded" error={metrics.error} onRetry={refetch} />
      </>
    );

  const labels = history.map((p) => formatClockShort(p.at));
  const idle = live.state === 'idle';
  const collecting = <Quiet>Collecting data: the chart starts in a few seconds</Quiet>;

  return (
    <>
      {head}
      <div className="next-board">
        <BoxedGroup level={2} title="Updates" caption={auto ? `Every ${CADENCES[cadence]} seconds, while this tab is in view` : undefined}>
          <SelectRow
            title="Refresh automatically"
            value={cadence}
            onChange={setCadence}
            options={[
              { value: '5s', label: 'Every 5 seconds' },
              { value: '30s', label: 'Every 30 seconds' },
              { value: 'off', label: 'Off' },
            ]}
          />
        </BoxedGroup>
        <SavingsHero savings={savings} />

        <section className="next-board__section" aria-labelledby="next-live-title">
          <div className="next-board__head">
            <h2 id="next-live-title" className="kit-card__title">Recent Activity</h2>
            <p className="kit-card__caption">{live.note}</p>
          </div>
          {!idle && (
            <CardGrid>
              {live.tiles.map((tile) => (
                <StatTile key={tile.title} title={tile.title} value={tile.value} tone={tile.tone} detail={tile.detail}>
                  {tile.spark && <Sparkline values={tile.spark.values} tone={tile.spark.tone} summary={tile.spark.summary} />}
                </StatTile>
              ))}
            </CardGrid>
          )}
        </section>

        <CardGrid>
          <BucketBars savings={savings} />
          <OpportunityCard savings={savings} />
          <MeterCard title="Disks" wide rows={f.disks} max={1} mono={false} empty="Not measured yet: the disk monitor measures every 30 seconds" caption="Used space; Low, High and Critical are the proxy's disk levels" />
          {!idle && (
            <>
              <Card title="Traffic" wide caption="Requests per second by answer: client errors (4xx) are a normal step for many S3 clients">
                {live.state !== 'live' ? (
                  collecting
                ) : (
                  <AreaChart
                    title="Requests"
                    titleHidden
                    labels={labels}
                    stacked
                    series={[
                      { name: 'Success', values: history.map((p) => perSecond(p.requests - p.client - p.server, p)) },
                      { name: 'Client errors', values: history.map((p) => perSecond(p.client, p)), tone: 'warning' },
                      { name: 'Server errors', values: history.map((p) => perSecond(p.server, p)), tone: 'destructive' },
                    ]}
                    format={rateText}
                  />
                )}
              </Card>
              <MeterCard title="Responses by Status" rows={f.statuses} empty="No requests since the proxy started" />
              <Card title="Latency" caption="Requests by how long they took, since the proxy started">
                {f.latency.length > 0 ? <Columns title="Latency" columns={f.latency} format={fmtNum} /> : <Quiet>No requests since the proxy started</Quiet>}
              </Card>
              <Card title="Average Latency" caption="The average of the requests in each sample">
                {live.state !== 'live' ? collecting : <AreaChart title="Average Latency" titleHidden labels={labels} series={[{ name: 'Average latency', values: history.map((p) => p.latencyMs) }]} format={(n) => `${n.toFixed(1)} ms`} />}
              </Card>
              <Card title="Cache Lookups" caption="Hits and misses of the reference cache per second">
                {live.state !== 'live' ? (
                  collecting
                ) : (
                  <AreaChart
                    title="Cache Lookups"
                    titleHidden
                    labels={labels}
                    series={[
                      { name: 'Hits', values: history.map((p) => perSecond(p.hits, p)) },
                      { name: 'Misses', values: history.map((p) => perSecond(p.misses, p)), tone: 'destructive' },
                    ]}
                    format={rateText}
                  />
                )}
              </Card>
              <Card title="Compression Ratios" caption="Deltas by their size as a share of the original; lower saves more">
                {f.compression.length > 0 ? <Columns title="Compression Ratios" columns={f.compression} format={fmtNum} /> : <Quiet>No deltas since the proxy started</Quiet>}
              </Card>
              <MeterCard title="Requests by Operation" rows={f.operations} mono={false} empty="No requests since the proxy started" />
              <MeterCard title="Storage Decisions" rows={f.decisions} empty="No uploads since the proxy started" />
            </>
          )}
          <BackendsCard />
          <RecentJobsCard />
        </CardGrid>

        <div className="next-board__details">
          <BoxedGroup level={2} title="Requests" caption="Since the proxy started">
            <PropertyRow label="Total" value={f.requests.total} />
            <PropertyRow label="Average Latency" value={f.requests.latency} />
            <PropertyRow label="Server Errors" below={f.requests.errors ?? undefined} value={toned(f.requests.errorTone, f.requests.errorRate)} />
            <PropertyRow label="Client Errors" value={f.requests.clientErrors} />
            <PropertyRow label="Peak Memory" value={f.memory} />
          </BoxedGroup>
          <BoxedGroup level={2} title="Reference Cache">
            <MeterRows rows={[{ name: 'Use', detail: f.cache.used, value: f.cache.utilizationRatio, text: f.cache.utilization, tone: f.cache.utilizationTone }]} max={1} />
            <PropertyRow label="Hit Rate" below={`${f.cache.lookups}. ${f.cache.hitHint}`} value={toned(f.cache.hitTone, f.cache.hitRate)} />
            <PropertyRow label="Entries" below={f.cache.perEntry} value={f.cache.entries} />
          </BoxedGroup>
          <BoxedGroup level={2} title="Delta Codec">
            <PropertyRow label="Average Encode" below={f.codec.encodes} value={f.codec.encode} />
            <PropertyRow label="Average Decode" below={f.codec.decodes} value={f.codec.decode} />
            <PropertyRow label="Average Compression" below="The delta size as a share of the original; lower saves more" value={f.codec.compression} />
            <PropertyRow label="Free Codec Slots" below={f.codec.slotsTone === 'bad' ? 'None free: new requests can fail with 503' : undefined} value={toned(f.codec.slotsTone, f.codec.slots)} />
          </BoxedGroup>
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
          <BoxedGroup level={2} title="Storage Cost" caption="The price that turns the saved size into a monthly figure">
            <SelectRow title="Price per GiB and month" value={priceChoice(costRate)} onChange={(v) => chooseRate(v === CUSTOM ? costRate : Number(v))} options={priceOptions(costRate)} />
          </BoxedGroup>
        </div>
      </div>
    </>
  );
}

/** "under $0.01/mo": the amount is big, the words and the unit are small, so the figure fits one line in a half-width column. */
function MoneyPerMonth({ text }: { text: string }) {
  const m = /^(under )?(.+?)(\/mo)?$/.exec(text);
  if (!m) return <>{text}</>;
  return (
    <>
      {m[1] && <span className="next-figure__unit">{m[1]}</span>}
      {m[2]}
      {m[3] && <span className="next-figure__unit">{m[3]}</span>}
    </>
  );
}
