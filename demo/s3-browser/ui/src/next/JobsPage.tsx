import { useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react';
import { useQuery, useQueryClient } from '@tanstack/react-query';
import { Link } from 'react-aria-components';
import { getBulkJob, getJobRuns, runJobAction, type RunEntry } from '../adminApi';
import { ApiError, isSessionExpired } from '../errorHandling';
import { useSessionExpiredOn } from '../hooks/useSessionExpiredOn';
import { ACTIVE_POLL_MS, isActiveJobStatus } from '../jobsView';
import { withParams } from '../nextUi';
import { useBucketNames } from '../queries/backends';
import { useJob, useJobFailures, useRunList } from '../queries/jobs';
import { qk } from '../queries/keys';
import { isRuleRun } from '../runsView';
import { relativeTime } from '../utils';
import { ActionRow, BoxedGroup, ButtonRow, EmptyRow, LinkRow, PropertyRow, SelectRow, SwitchRow } from '../kit/BoxedList';
import { Button } from '../kit/Button';
import { Dialog } from '../kit/Dialog';
import { PathBar } from '../kit/PathBar';
import { LoadingState, Placeholder } from '../kit/StatePage';
import { StatusText } from '../kit/Status';
import { useToast } from '../kit/toastContext';
import { failureText } from './errorText';
import { ListHead, LoadFailed } from './ListParts';
import { classicPage, settingsHref } from './settingsNav';
import { fieldSentence } from './usersView';
import {
  ALL,
  bucketChoices,
  canRemove,
  dataText,
  failureObject,
  failuresCaption,
  filtered,
  INSTANCE_NOTE,
  jobsParams,
  kindChoices,
  missingRuleRun,
  oneOffRecord,
  parseJobsQuery,
  removeAsk,
  oldRuleFilter,
  RETENTION_NOTE,
  ruleFilterText,
  RULE_RUNS_READ,
  ruleRunRecord,
  runActions,
  runCountsText,
  runHeading,
  runNote,
  runProgressText,
  runStatusWord,
  runSubjectText,
  runTimeText,
  scopeLine,
  showsFailures,
  splitRunId,
  startedByText,
  STATUS_CHOICES,
  stopAsk,
  stoppedRunNote,
  stopVerb,
  waitText,
  type JobsQuery,
  type StatusChoice,
} from './jobRunsView';
import { killCheck, removeFailure, STOP_ANSWER_MS, stepStop, stopLine, stopRefusal, stopRetryable, type StopEvent, type StopState } from './jobStop';

interface PageProps {
  search: string;
  navigate: (url: string, opts?: { replace?: boolean }) => void;
  onSessionExpired: () => void;
}

const LIST_HREF = settingsHref({ page: 'jobs' });
const BULK_KINDS = new Set(['delete', 'copy', 'move']);
const clock = (ms: number) => new Date(ms).toLocaleTimeString();
const focusLost = () => document.activeElement === null || document.activeElement === document.body || !document.activeElement.isConnected;

/** The status words of a run, its counts or progress, and its time, in the quiet line under its title. */
function RunSummary({ run, now }: { run: RunEntry; now: number }) {
  const status = runStatusWord(run);
  const subject = runSubjectText(run);
  return (
    <span className="next-lines">
      {subject && <span className="next-quiet kit-truncate" data-truncate="" title={subject}>{subject}</span>}
      <span>
        <StatusText tone={status.tone}>{status.text}</StatusText>
        {' · '}
        {runProgressText(run) ?? runCountsText(run)}
      </span>
      <span className="next-quiet">{`${startedByText(run)} · ${runTimeText(run, now)}`}</span>
    </span>
  );
}

/** Settings › Jobs: every run of this instance (rule runs and one-off jobs), with filters; a run opens its detail. */
export function JobsList({ search, navigate, onSessionExpired }: PageProps) {
  const q = parseJobsQuery(search);
  const oldRule = q.job ? oldRuleFilter(q.job) : null;
  const runs = useRunList(q.filters);
  useSessionExpiredOn(runs.error, onSessionExpired);
  const buckets = useBucketNames();
  const rows = useMemo(() => (runs.data?.pages ?? []).flatMap((p) => p.runs), [runs.data]);
  const now = runs.dataUpdatedAt || Date.now();

  // An old link to a rule (`jobs?job=replication:<rule>`) lists the runs of that rule.
  useEffect(() => {
    if (oldRule) navigate(withParams(LIST_HREF, jobsParams({ filters: { rule: oldRule }, job: null })), { replace: true });
  }, [oldRule, navigate]);
  if (oldRule) return null;

  const go = (next: Partial<JobsQuery>, replace = true) => navigate(withParams(LIST_HREF, jobsParams({ ...q, ...next })), { replace });
  const setFilter = (next: Partial<JobsQuery['filters']>) => go({ filters: { ...q.filters, ...next }, job: null });

  if (q.job)
    return (
      <JobDetail
        key={q.job}
        id={q.job}
        listed={rows.find((r) => r.id === q.job)}
        listReady={runs.data !== undefined}
        listUpdatedAt={runs.dataUpdatedAt}
        backHref={withParams(LIST_HREF, jobsParams({ ...q, job: null }))}
        onRefreshList={() => void runs.refetch()}
        navigate={navigate}
        onSessionExpired={onSessionExpired}
      />
    );

  let content;
  if (runs.isLoading) content = <LoadingState label="Loading the jobs" />;
  else if (!runs.data) content = <LoadFailed title="The Jobs Cannot Be Loaded" error={runs.error} onRetry={() => void runs.refetch()} />;
  else
    content = (
      <BoxedGroup level={2} title="Runs" caption={RETENTION_NOTE}>
        {rows.length === 0 && <EmptyRow>{filtered(q.filters) ? 'No runs match these filters' : 'No runs'}</EmptyRow>}
        {rows.map((r) => (
          <ButtonRow key={r.id} title={runHeading(r)} subtitle={<RunSummary run={r} now={now} />} onPress={() => go({ job: r.id }, false)} />
        ))}
        {runs.hasNextPage && (
          <ActionRow label={runs.isFetchingNextPage ? 'Loading Older Runs…' : 'Show Older Runs'} isDisabled={runs.isFetchingNextPage} onPress={() => void runs.fetchNextPage()} />
        )}
      </BoxedGroup>
    );

  return (
    <>
      <ListHead title="Jobs" path="jobs" refreshing={runs.isFetching && !runs.isLoading} onRefresh={() => void runs.refetch()}>
        <p className="next-caption">{INSTANCE_NOTE}</p>
      </ListHead>
      <div className="next-stack">
        <BoxedGroup>
          <SelectRow<StatusChoice> title="Status" value={q.filters.status ?? 'all'} onChange={(s) => setFilter({ status: s === 'all' ? undefined : s })} options={STATUS_CHOICES} />
          <SelectRow title="Kind" value={q.filters.kind ?? ALL} onChange={(k) => setFilter({ kind: k === ALL ? undefined : k })} options={kindChoices()} />
          <SelectRow title="Bucket" value={q.filters.bucket ?? ALL} onChange={(b) => setFilter({ bucket: b === ALL ? undefined : b })} options={bucketChoices(buckets, q.filters.bucket)} />
          {q.filters.rule && <PropertyRow label="Rule" value={ruleFilterText(q.filters.rule)} action={<Button onPress={() => setFilter({ rule: undefined })}>Show Every Rule</Button>} />}
          <SwitchRow
            title="Show Runs That Changed Nothing"
            subtitle="Rule runs that copied, deleted and failed no object"
            isSelected={q.filters.noop === true}
            onChange={(on) => setFilter({ noop: on || undefined })}
          />
        </BoxedGroup>
        {content}
        <BoxedGroup level={2} title="Start a Job" caption="A job starts from the page of what it changes">
          <LinkRow href={settingsHref({ page: 'buckets' })} title="Buckets" subtitle="Migrate or re-encrypt a bucket from its page" />
          <LinkRow href={settingsHref({ page: 'replication' })} title="Replication Rules" subtitle="Run a rule now" />
          <LinkRow href={settingsHref({ page: 'lifecycle' })} title="Lifecycle Rules" subtitle="Run a rule now" />
          <LinkRow href={classicPage('jobs').href} leaves={classicPage('jobs').leaves} title="Heal Metadata" subtitle="Write the proxy's metadata onto objects that lack it" />
        </BoxedGroup>
      </div>
    </>
  );
}

interface DetailProps {
  id: string;
  /** The run as the list holds it: the list query is then its one reader. */
  listed: RunEntry | undefined;
  /** The list answered: only then does a run it does not hold get a read of its own. */
  listReady: boolean;
  /** When the list answered last: the clock of the times the detail shows. */
  listUpdatedAt: number;
  backHref: string;
  onRefreshList: () => void;
  navigate: PageProps['navigate'];
  onSessionExpired: () => void;
}

/** One run: what it did, its failures, and Stop or Remove. */
function JobDetail({ id, listed, listReady, listUpdatedAt, backHref, onRefreshList, navigate, onSessionExpired }: DetailProps) {
  const toast = useToast();
  const qc = useQueryClient();
  const { jobId, runId } = splitRunId(id);
  const rule = runId !== null;
  const last = useRef<RunEntry | undefined>(listed);
  if (listed) last.current = listed;

  // A run the list does not hold is read on its own, while it is active.
  const own = listReady && !listed;
  const oneOff = useJob(own && !rule ? jobId : null);
  const ruleRuns = useQuery({
    queryKey: [...qk.jobs.runs(jobId), 'detail'],
    queryFn: () => getJobRuns(jobId, RULE_RUNS_READ),
    enabled: own && rule,
    retry: false,
    refetchInterval: (query) => {
      const mine = query.state.data?.runs.find((r) => r.id === runId);
      return mine && isActiveJobStatus(mine.status) ? ACTIVE_POLL_MS : false;
    },
  });
  useSessionExpiredOn(oneOff.error ?? ruleRuns.error, onSessionExpired);
  const ruleEntry = ruleRuns.data?.runs.find((r) => r.id === runId);
  // One record per answer: a new object on each render loops every effect that reads it.
  const fresh = useMemo<RunEntry | undefined>(
    () => listed ?? (oneOff.data ? oneOffRecord(oneOff.data, last.current) : ruleEntry ? ruleRunRecord(ruleEntry, jobId, last.current) : undefined),
    [listed, oneOff.data, ruleEntry, jobId],
  );
  // A run that left the list (a filter) stays on screen, as last read, while its own read loads.
  const record = fresh ?? (own && (oneOff.isLoading || ruleRuns.isLoading) ? last.current : undefined);
  if (record) last.current = record;
  const missing = !record && ruleRuns.data !== undefined && !ruleEntry && runId !== null ? missingRuleRun(ruleRuns.data.runs, runId) : null;
  const gone = !record && ((oneOff.error instanceof ApiError && oneOff.error.status === 404) || missing !== null);
  const loading = !record && !gone && (!listReady || oneOff.isLoading || ruleRuns.isLoading);
  const readError = !record && !gone && !loading ? (oneOff.error ?? ruleRuns.error) : null;

  // A queued browser job may wait for a time (a delayed delete): one read of it.
  const maintenanceId = !rule ? Number(jobId.replace(/^maintenance:/, '')) : NaN;
  const queuedBulk = record?.status === 'queued' && BULK_KINDS.has(record.kind) && Number.isInteger(maintenanceId);
  const bulk = useQuery({ queryKey: ['jobs', 'bulk', maintenanceId], queryFn: () => getBulkJob(maintenanceId), enabled: queuedBulk, retry: false, staleTime: Infinity });
  // Read: a time or null (none); undefined: not known (no read, or it failed).
  const notBefore = bulk.data ? (bulk.data.job.not_before ?? null) : undefined;

  // A refetch of a disabled query still fetches (TanStack v5), so every refetch checks `withFailures`.
  const withFailures = record !== undefined && showsFailures(record);
  const failures = useJobFailures(withFailures ? jobId : null, runId ?? undefined);
  const failedCount = withFailures ? record.progress.failed + record.progress.skipped : undefined;
  const refetchFailures = failures.refetch;
  useEffect(() => {
    if (failedCount !== undefined) void refetchFailures();
  }, [failedCount, refetchFailures]);

  const [stop, setStop] = useState<StopState | null>(null);
  const step = (e: StopEvent) => setStop((s) => stepStop(s, e));
  // An older run is not gone: no read says anything about it.
  const readStatus = record ? record.status : gone && !missing?.older ? null : undefined;
  useEffect(() => {
    if (readStatus !== undefined) setStop((s) => stepStop(s, { type: 'read', status: readStatus }));
  }, [readStatus]);

  const [asking, setAsking] = useState<'stop' | 'remove' | null>(null);
  // The clock of the times shown: when the record's read answered.
  const [mountedAt] = useState(() => Date.now());
  const now = (listed ? listUpdatedAt : oneOff.dataUpdatedAt || ruleRuns.dataUpdatedAt) || mountedAt;

  // Focus: the heading once the run shows, and again when a Stop or Retry Stop row goes away under the focus.
  const heading = useRef<HTMLHeadingElement>(null);
  const shown = record !== undefined;
  useEffect(() => {
    // Only a lost focus or one in the page's main area: never focus that the user moved to the sidebar or top bar.
    if (shown && (focusLost() || document.activeElement?.closest('main'))) heading.current?.focus();
  }, [shown]);
  const canStop = record !== undefined && runActions(record).includes('stop');
  const canRetry = stopRetryable(stop);
  const had = useRef({ canStop, canRetry });
  const refocus = useRef(false);
  // Layout effects: they act before the page's focus keeper moves a lost focus to the first link of the page.
  useLayoutEffect(() => {
    const stopGone = had.current.canStop && !canStop;
    const gone = stopGone || (had.current.canRetry && !canRetry);
    had.current = { canStop, canRetry };
    if (!gone) return;
    refocus.current = true;
    // The run ended under an open Stop dialog: its text no longer holds.
    if (stopGone) setAsking((a) => (a === 'stop' ? null : a));
  }, [canStop, canRetry]);
  useLayoutEffect(() => {
    if (!refocus.current || asking !== null) return;
    refocus.current = false;
    if (focusLost()) heading.current?.focus();
    // A closing dialog can refuse focus (the page is still inert) and give it back later, in a microtask.
    queueMicrotask(() => {
      if (focusLost()) heading.current?.focus();
    });
  }, [asking, canStop, canRetry]);

  const checkAgain = () => {
    onRefreshList();
    if (own) void (rule ? ruleRuns.refetch() : oneOff.refetch());
    if (withFailures) void failures.refetch();
  };

  /** Sends the stop: a kill only to the newest run of its rule while it runs; the line below says what came back. */
  const sendStop = async () => {
    step({ type: 'send' });
    // One deadline for the check read and the POST: no answer by then is "not known", with Retry Stop.
    const deadline = new AbortController();
    const timer = setTimeout(() => deadline.abort(new DOMException('The stop got no answer', 'TimeoutError')), STOP_ANSWER_MS);
    try {
      if (rule && runId !== null) {
        const check = killCheck((await getJobRuns(jobId, 20, deadline.signal)).runs, runId);
        if (!check.send) {
          check.events.forEach(step);
          return;
        }
      }
      step({ type: 'answer', body: await runJobAction(jobId, rule ? 'kill' : 'cancel', '', deadline.signal) });
    } catch (e) {
      if (isSessionExpired(e)) onSessionExpired();
      step({ type: 'failed', refusal: stopRefusal(e) });
    } finally {
      clearTimeout(timer);
      void qc.invalidateQueries({ queryKey: qk.jobs.all() });
    }
  };
  // The dialog stays busy until the answer: closed earlier, it gives focus back to a Stop row that is disabled while it sends.
  const confirmStop = async (): Promise<null> => {
    await sendStop();
    setAsking(null);
    return null;
  };
  const remove = async (): Promise<string | null> => {
    // On a rule id the same verb deletes the rule itself.
    if (!canRemove(jobId)) return 'Only a one-off job can be removed from the list';
    try {
      await runJobAction(jobId, 'delete');
      setAsking(null);
      navigate(backHref, { replace: true });
      toast({ title: 'Job removed from the list' });
      void qc.invalidateQueries({ queryKey: qk.jobs.all() });
      return null;
    } catch (e) {
      if (!isSessionExpired(e)) return removeFailure(e);
      onSessionExpired();
      return null;
    }
  };

  const crumbs = [{ label: 'Jobs', href: backHref }, ...(record ? [{ label: runHeading(record), href: withParams(LIST_HREF, { job: id }) }] : [])];
  const what = rule ? 'run' : 'job';
  const line = stopLine(stop, what, (s) => runStatusWord({ status: s as RunEntry['status'], kind: record?.kind ?? '', progress: record?.progress ?? { processed: 0, bytes: 0, failed: 0, skipped: 0 } }).text);

  // One live region for the whole detail: it is there before its first message (a new region is not read out).
  const head = (
    <header className="next-pagehead">
      <PathBar crumbs={crumbs} />
      {record && (
        <>
          <div className="next-viewhead">
            <h1 ref={heading} className="next-title" tabIndex={-1}>{runHeading(record)}</h1>
            <Button onPress={checkAgain}>Check Again</Button>
          </div>
          <p className="next-caption">{INSTANCE_NOTE}</p>
        </>
      )}
      <p role="status" aria-label="Stop Progress" className="next-caption">{line}</p>
    </header>
  );

  if (!record) {
    let body;
    if (loading) body = <LoadingState label="Loading the job" />;
    else if (readError) body = <LoadFailed title="The Job Cannot Be Loaded" error={readError} onRetry={checkAgain} />;
    else
      body = (
        <Placeholder
          level={1}
          icon="warning"
          title={missing?.title ?? 'This Job Is No Longer Listed'}
          description={missing?.description ?? 'The proxy does not list it now, so this page cannot tell its state. It was removed, or the proxy no longer keeps it'}
          action={<Link className="kit-btn kit-btn--pill" href={backHref}>Show All Jobs</Link>}
        />
      );
    return (
      <>
        {head}
        {body}
      </>
    );
  }

  const status = runStatusWord(record);
  const note = runNote(record);
  const stopped = stoppedRunNote(record);
  const actions = runActions(record);
  const wait = waitText(notBefore, now, clock);
  const progress = runProgressText(record);
  const ask = asking === 'stop' ? stopAsk(record, { notBefore, nowMs: Date.now(), time: clock }) : asking === 'remove' ? removeAsk(record) : null;
  const failureList = failures.data?.failures ?? [];
  const failureTotal = failures.data?.total ?? failureList.length;

  return (
    <>
      {head}
      <div className="next-stack">
        <BoxedGroup level={2} title="Run">
          <PropertyRow label="Status" value={<StatusText tone={status.tone}>{status.text}</StatusText>} below={wait ?? stopped ?? undefined} />
          {note && <PropertyRow label="Note" below={<StatusText tone={note.tone}>{note.text}</StatusText>} />}
          <PropertyRow label="Objects" below={progress ? `${progress}: ${runCountsText(record)}` : runCountsText(record)} />
          <PropertyRow label="Data" value={dataText(record)} />
          <PropertyRow label="Scope" value={<code className="kit-mono">{scopeLine(record)}</code>} />
          <PropertyRow label="Started By" value={startedByText(record)} />
          <PropertyRow label="Time" below={runTimeText(record, now)} />
        </BoxedGroup>
        <BoxedGroup>
          {actions.includes('stop') && <ActionRow label={`${stopVerb(record)}…`} isDisabled={stop?.phase === 'sending'} onPress={() => setAsking('stop')} />}
          {stopRetryable(stop) && <ActionRow label="Retry Stop" onPress={() => void sendStop()} />}
          {isRuleRun(record) && <LinkRow href={settingsHref({ page: record.kind as 'replication' | 'lifecycle' })} title="Open Rule" />}
          {actions.includes('remove') && canRemove(jobId) && <ActionRow label="Remove From List…" destructive onPress={() => setAsking('remove')} />}
        </BoxedGroup>
        {withFailures && (
          <BoxedGroup level={2} title="Failures" caption={failuresCaption(record)}>
            {failures.isLoading && <EmptyRow>Loading the failures</EmptyRow>}
            {failures.error && <EmptyRow>{fieldSentence(failureText(failures.error, 'The proxy did not send the failures'))}</EmptyRow>}
            {failures.data && failureList.length === 0 && <EmptyRow>No failures recorded</EmptyRow>}
            {failureList.map((f) => (
              <PropertyRow
                key={f.id}
                label={relativeTime(f.occurred_at * 1000, { now })}
                below={
                  <span className="next-lines">
                    <code className="kit-mono kit-truncate" data-truncate="" title={failureObject(f)}>{failureObject(f)}</code>
                    <span>{f.error}</span>
                  </span>
                }
              />
            ))}
            {failureTotal > failureList.length && <EmptyRow>{`The newest ${failureList.length} of ${failureTotal.toLocaleString('en-US')} failures`}</EmptyRow>}
          </BoxedGroup>
        )}
      </div>
      <Dialog
        isOpen={ask !== null}
        title={ask?.title ?? ''}
        actionLabel={asking === 'remove' ? 'Remove From List' : stopVerb(record)}
        busyLabel={asking === 'remove' ? 'Removing…' : 'Stopping…'}
        destructive={asking === 'remove'}
        onCancel={() => setAsking(null)}
        onAction={asking === 'remove' ? remove : confirmStop}
      >
        <p>{ask?.text}</p>
      </Dialog>
    </>
  );
}
