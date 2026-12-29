import { useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react';
import { useQueryClient } from '@tanstack/react-query';
import { Link } from 'react-aria-components';
import { killRun, runJobAction, type RunEntry } from '../adminApi';
import { ApiError, isSessionExpired } from '../errorHandling';
import { useSessionExpiredOn } from '../hooks/useSessionExpiredOn';
import { withParams } from '../nextUi';
import { useBucketNames } from '../queries/backends';
import { useJobFailures, useRun, useRunList } from '../queries/jobs';
import { qk } from '../queries/keys';
import { isRuleRun } from '../runsView';
import { RelativeTime } from '../components/RelativeTime';
import { ActionRow, BoxedGroup, ButtonRow, EmptyRow, LinkRow, PropertyRow, SelectRow, SwitchRow } from '../kit/BoxedList';
import { Button } from '../kit/Button';
import { Dialog } from '../kit/Dialog';
import { PathBar } from '../kit/PathBar';
import { LoadingState, Placeholder } from '../kit/StatePage';
import { StatusText } from '../kit/Status';
import { useToast } from '../kit/toastContext';
import { failureLine } from '../failureReason';
import { isGone } from '../adminFailure';
import { failureToast, failureSentence } from './errorText';
import { ListHead, LoadFailed } from './ListParts';
import { HealMetadataDialog, ReencryptBucketsDialog } from './JobStartDialogs';
import { ruleHref, settingsHref } from './settingsNav';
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
  parseJobsQuery,
  removeAsk,
  oldRuleLink,
  RETENTION_NOTE,
  ruleFilterText,
  runActions,
  runObjectsText,
  runHeading,
  retryWaitText,
  runNote,
  runListCount,
  runStatusWord,
  runSubjectText,
  runStartedAtText,
  runTimeText,
  scopeLine,
  showsFailures,
  splitRunId,
  startedByText,
  STATUS_CHOICES,
  STATUS_NOTE,
  stopAsk,
  stoppedRunNote,
  stopVerb,
  waitText,
  type JobsQuery,
  type StatusChoice,
} from './jobRunsView';
import { removeFailure, STOP_ANSWER_MS, stepStop, stopLine, stopRefusal, stopRetryable, type StopEvent, type StopState } from './jobStop';
import { formatClock } from '../dateTime';
import { waitingForText } from '../jobsView';
import { setPageSubject } from '../pageTitle';
import PathText from '../components/PathText';

interface PageProps {
  search: string;
  navigate: (url: string, opts?: { replace?: boolean }) => void;
  onSessionExpired: () => void;
}

const LIST_HREF = settingsHref({ page: 'jobs' });
const clock = (ms: number) => formatClock(ms);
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
        {runListCount(run, { nowMs: now, time: clock })}
      </span>
      <span className="next-quiet" title={runStartedAtText(run) ?? undefined}>{`${startedByText(run)} · ${runTimeText(run, now)}`}</span>
    </span>
  );
}

/** Settings › Jobs: every run of this instance (rule runs and one-off jobs), with filters; a run opens its detail. */
export function JobsList({ search, navigate, onSessionExpired }: PageProps) {
  const q = parseJobsQuery(search);
  const oldRule = q.job ? oldRuleLink(q.job) : null;
  const runs = useRunList(q.filters);
  useSessionExpiredOn(runs.error, onSessionExpired);
  const buckets = useBucketNames();
  const [starting, setStarting] = useState<'heal' | 'reencrypt' | null>(null);
  const rows = useMemo(() => (runs.data?.pages ?? []).flatMap((p) => p.runs), [runs.data]);
  const now = runs.dataUpdatedAt || Date.now();

  // An old link to a rule (`jobs?job=replication:<rule>`) opens that rule on its page.
  const oldHref = oldRule ? ruleHref(oldRule.kind, oldRule.rule) : null;
  useEffect(() => {
    if (oldHref) navigate(oldHref, { replace: true });
  }, [oldHref, navigate]);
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
  else if (!runs.data) content = <LoadFailed title="Jobs Cannot Be Loaded" error={runs.error} onRetry={() => void runs.refetch()} />;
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
        <BoxedGroup intro={STATUS_NOTE}>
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
        <BoxedGroup level={2} title="Start a Job" caption="A job on one bucket or one rule starts from its page. A job on several buckets starts here">
          <LinkRow href={settingsHref({ page: 'buckets' })} title="Buckets" subtitle="Migrate or re-encrypt a bucket from its page" />
          <LinkRow href={settingsHref({ page: 'replication' })} title="Replication Rules" subtitle="Run a rule now" />
          <LinkRow href={settingsHref({ page: 'lifecycle' })} title="Lifecycle Rules" subtitle="Run a rule now" />
          <ActionRow label="Re-Encrypt Buckets…" onPress={() => setStarting('reencrypt')} />
          <ActionRow label="Heal Metadata…" onPress={() => setStarting('heal')} />
        </BoxedGroup>
      </div>
      {starting === 'heal' && <HealMetadataDialog onClose={() => setStarting(null)} onSessionExpired={onSessionExpired} />}
      {starting === 'reencrypt' && <ReencryptBucketsDialog onClose={() => setStarting(null)} onSessionExpired={onSessionExpired} />}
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
  const read = useRun(own ? id : null);
  useSessionExpiredOn(read.error, onSessionExpired);
  // A run that left the list (a filter) stays on screen, as last read, while its own read loads.
  const record = listed ?? read.data ?? (own && read.isLoading ? last.current : undefined);
  if (record) last.current = record;
  const gone = !record && read.error instanceof ApiError && read.error.status === 404;
  const loading = !record && !gone && (!listReady || read.isLoading);
  const readError = !record && !gone && !loading ? read.error : null;
  const notBefore = record?.not_before ?? null;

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
  const readStatus = record ? record.status : gone ? null : undefined;
  useEffect(() => {
    if (readStatus !== undefined) setStop((s) => stepStop(s, { type: 'read', status: readStatus }));
  }, [readStatus]);

  const [asking, setAsking] = useState<'stop' | 'remove' | null>(null);
  // The clock of the times shown: when the record's read answered.
  const [mountedAt] = useState(() => Date.now());
  const now = (listed ? listUpdatedAt : read.dataUpdatedAt) || mountedAt;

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
    if (own) void read.refetch();
    if (withFailures) void failures.refetch();
  };

  /** Sends the stop of this run; the line below says what came back. */
  const sendStop = async () => {
    step({ type: 'send' });
    // No answer by then is "not known", with Retry Stop.
    const deadline = new AbortController();
    const timer = setTimeout(() => deadline.abort(new DOMException('The stop got no answer', 'TimeoutError')), STOP_ANSWER_MS);
    try {
      const { signal } = deadline;
      step({ type: 'answer', body: await (runId !== null ? killRun(jobId, runId, { signal }) : runJobAction(jobId, 'cancel', '', signal)) });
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
      // Removed elsewhere: the dialog closes with the sentence, the page goes back to the list and the row goes.
      if (isGone(e)) {
        setAsking(null);
        navigate(backHref, { replace: true });
        toast(failureToast(failureSentence(e, 'The proxy did not remove the job')));
        void qc.invalidateQueries({ queryKey: qk.jobs.all() });
        return null;
      }
      if (!isSessionExpired(e)) return removeFailure(e);
      onSessionExpired();
      return null;
    }
  };

  // The tab names the open job, not only the list.
  const subject = record ? runHeading(record) : undefined;
  useEffect(() => {
    setPageSubject(subject);
    return () => setPageSubject(undefined);
  }, [subject]);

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
          title={rule ? 'This Run Is No Longer Listed' : 'This Job Is No Longer Listed'}
          description={`The proxy does not list it now, so this page cannot tell its state. ${rule ? 'Its rule was deleted' : 'It was removed'}, or the proxy no longer keeps it`}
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
  const ask = asking === 'stop' ? stopAsk(record, { notBefore, nowMs: Date.now(), time: clock }) : asking === 'remove' ? removeAsk(record) : null;
  const failureList = failures.data?.failures ?? [];
  const failureTotal = failures.data?.total ?? failureList.length;

  return (
    <>
      {head}
      <div className="next-stack">
        <BoxedGroup level={2} title="Run">
          <PropertyRow label="Status" value={<StatusText tone={status.tone}>{status.text}</StatusText>} below={retryWaitText(record, { nowMs: now, time: clock }) ?? wait ?? waitingForText(record) ?? stopped ?? undefined} />
          {note && <PropertyRow label="Note" below={<StatusText tone={note.tone}>{note.text}</StatusText>} />}
          <PropertyRow label="Objects" below={runObjectsText(record)} />
          <PropertyRow label="Data" value={dataText(record)} />
          <PropertyRow label="Scope" value={<code className="kit-mono">{scopeLine(record)}</code>} />
          <PropertyRow label="Started By" value={startedByText(record)} />
          <PropertyRow label="Time" value={runStartedAtText(record) ?? undefined} below={runTimeText(record, now)} />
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
            {failures.error && <EmptyRow>{failureSentence(failures.error, 'The proxy did not send the failures')}</EmptyRow>}
            {failures.data && failureList.length === 0 && <EmptyRow>No failures recorded</EmptyRow>}
            {failureList.map((f) => (
              <PropertyRow
                key={f.id}
                label={<RelativeTime at={f.occurred_at * 1000} now={now} />}
                below={
                  <span className="next-lines">
                    <code className="kit-mono"><PathText text={failureObject(f)} /></code>
                    <span>{failureLine(f.error)}</span>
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
        target={{ kind: 'Run', name: record ? runHeading(record) : '' }}
        onCancel={() => setAsking(null)}
        onAction={asking === 'remove' ? remove : confirmStop}
      >
        <p>{ask?.text}</p>
      </Dialog>
    </>
  );
}
