import { useEffect, useId, useLayoutEffect, useRef, useState } from 'react';
import { Link } from 'react-aria-components';
import { isActiveJobStatus, stepPendingReverify, type PendingReverify } from '../jobsView';
import { isSessionExpired } from '../errorHandling';
import { useSessionExpiredOn } from '../hooks/useSessionExpiredOn';
import { useObjRate } from '../hooks/useObjRate';
import { useCancelVerify, useJobs, useParityStatus, useRunReplicationNow, useStartVerify } from '../queries/jobs';
import { auditBlockedReason, verifyPhaseLabel, verifyProgress } from '../components/jobs/verifyView';
import type { ParityOutcome, ParityPhase } from '../adminApi';
import { ActionRow, BoxedGroup, EmptyRow, PropertyRow } from '../kit/BoxedList';
import { PathBar } from '../kit/PathBar';
import { Banner } from '../kit/Shell';
import { LoadingState, Placeholder } from '../kit/StatePage';
import { StatusText } from '../kit/Status';
import { Button } from '../kit/Button';
import { failureText } from './errorText';
import { ruleHref, settingsHref, verifyHref } from './settingsNav';
import { fieldSentence } from './usersView';
import {
  actionableText,
  differenceRows,
  findingRows,
  findingsCaption,
  lastAttemptText,
  offersRunNow,
  partialNote,
  provenanceLines,
  ruleContextText,
  runningLine,
  sizeOnlyNote,
  unreadList,
  verdictOf,
  verifyState,
} from './verifyPageView';

interface Props {
  rule: string;
  onSessionExpired: () => void;
}

const LIST_HREF = settingsHref({ page: 'replication' });
const focusLost = () => document.activeElement === null || document.activeElement === document.body || !document.activeElement.isConnected;

/** A running audit: its phase, the count and the rate, a bar, and Cancel; `previous` says the result under it is not live. */
function RunningGroup({ label, scanned, total, phase, onCancel, previous }: { label: string; scanned: number | undefined; total: number | undefined; phase: ParityPhase | undefined; onCancel?: () => void; previous?: string }) {
  const rate = useObjRate(scanned);
  const prog = verifyProgress(scanned, total, phase);
  const line = scanned == null ? 'Starting the scan…' : runningLine(prog.text, rate);
  return (
    <BoxedGroup level={2} title={label} caption={previous ?? 'Comparing recorded metadata, with no downloads. The audit runs in the background: leave this page and come back'}>
      <PropertyRow
        label="Progress"
        below={<span role="status">{line || 'Comparing…'}</span>}
        value={<progress className="next-progress" max={100} value={prog.determinate ? prog.percent : undefined} aria-label="Audit progress" />}
      />
      {onCancel && <ActionRow label="Cancel Audit" onPress={onCancel} />}
    </BoxedGroup>
  );
}

/** The unread objects of a partial result: the errors, the names, and the re-check. */
function UnreadGroup({ outcome, blocked, onRecheck }: { outcome: ParityOutcome; blocked: string | null; onRecheck: () => void }) {
  const note = partialNote(outcome);
  const blockedId = useId();
  const list = unreadList(outcome.unresolved_keys);
  if (!note) return null;
  const unread = (outcome.unresolved ?? 0) > 0 && !outcome.cap_hit;
  return (
    <BoxedGroup level={2} title={note.title} caption={note.text}>
      {unread &&
        list.errors.map((e) => <PropertyRow key={e} label={list.errors.length === 1 ? 'Error of the Last Read' : 'Error of a Last Read'} below={e} mono />)}
      {unread && list.names.length > 0 && <PropertyRow label={`Unread Objects (${(outcome.unresolved_keys ?? []).length.toLocaleString()})`} below={`${list.names.join(', ')}${list.more > 0 ? ` and ${list.more.toLocaleString()} more` : ''}`} mono />}
      {unread && list.recheck && <ActionRow label={list.recheck} onPress={onRecheck} isDisabled={blocked !== null} describedBy={blocked ? blockedId : undefined} />}
      {blocked && unread && list.recheck && <span id={blockedId} className="kit-group__caption">{blocked}</span>}
    </BoxedGroup>
  );
}

/** Settings › Replication › Verify the Copies: the metadata audit of one rule's mirror, its verdict and its findings. */
export function VerifyPage({ rule, onSessionExpired }: Props) {
  const status = useParityStatus(rule);
  const start = useStartVerify(rule);
  const cancel = useCancelVerify(rule);
  const runNow = useRunReplicationNow();
  const jobs = useJobs();
  const blockedId = useId();
  const [pending, setPending] = useState<PendingReverify | null>(null);
  const heading = useRef<HTMLHeadingElement>(null);
  useSessionExpiredOn(status.error, onSessionExpired);

  const ruleRow = jobs.data?.jobs.find((j) => j.id === `replication:${rule}`) ?? null;
  const startAudit = start.mutate;
  // After Run Now: audit again when the run ends (the server refuses an audit while the run holds the rule).
  useEffect(() => {
    if (!pending) return;
    const step = stepPendingReverify(pending, ruleRow);
    if (step.start) {
      setPending(null);
      startAudit();
    } else if (step.next !== pending) setPending(step.next);
  }, [pending, ruleRow, startAudit]);

  const s = status.data;
  const cancelling = s?.status === 'cancelling' || cancel.isPending;
  const active = !!s && s.status !== 'idle' && isActiveJobStatus(s.status);
  const running = active || cancelling || start.isPending;
  // While an audit runs the server keeps the last result apart: it stays in view, as an old one.
  const outcome = s?.outcome ?? (running ? s?.previous_outcome : undefined);
  const blocked = running ? null : auditBlockedReason(ruleRow?.status);
  const rechecking = running && (s?.scope ?? start.variables) === 'unresolved';
  const state = verifyState({ loading: status.isLoading, running, status: s?.status, hasOutcome: outcome !== undefined });
  const runLabel = verifyPhaseLabel(s?.phase, { cancelling, rechecking });
  const run = () => {
    if (!blocked) start.mutate();
  };
  const recheck = () => {
    if (!blocked) start.mutate('unresolved');
  };
  const stop = () => {
    if (s?.job_id != null) cancel.mutate(s.job_id);
  };
  const runRule = () => {
    if (runNow.isPending || pending !== null) return;
    runNow.mutate(rule, { onSuccess: () => setPending({ baselineLastRunAt: ruleRow?.last_run_at ?? null, sawActive: false }) });
  };

  // A press that removes its own button hands the focus to the heading.
  useLayoutEffect(() => {
    if (focusLost()) heading.current?.focus();
  }, [state, running]);
  useEffect(() => {
    for (const e of [start.error, cancel.error, runNow.error]) if (isSessionExpired(e)) onSessionExpired();
  }, [start.error, cancel.error, runNow.error, onSessionExpired]);

  const crumbs = [
    { label: 'Replication', href: LIST_HREF },
    { label: rule, href: ruleHref('replication', rule) },
    { label: 'Verify', href: verifyHref(rule) },
  ];
  const head = (
    <header className="next-pagehead">
      <PathBar crumbs={crumbs} />
      <div className="next-viewhead">
        <h1 className="next-title" tabIndex={-1} ref={heading}>Verify the Copies</h1>
      </div>
      <p className="next-caption">{`A metadata audit of rule ${rule}: it checks that every source object exists on the destination and that the recorded checksums and sizes agree`}</p>
    </header>
  );

  if (status.isLoading) return <LoadingState label="Loading the verification" heading="Verify the Copies" />;
  if (!s) {
    return (
      <Placeholder
        level={1}
        icon="warning"
        title="The Verification Cannot Be Loaded"
        description={fieldSentence(failureText(status.error, 'The proxy did not answer'))}
        action={<Button variant="pill" onPress={() => void status.refetch()}>Retry</Button>}
      />
    );
  }
  const ruleMissing = jobs.data !== undefined && ruleRow === null;
  const errors = [
    runNow.error && failureText(runNow.error, 'The proxy did not start the run'),
    start.error && failureText(start.error, 'The proxy did not start the audit'),
    cancel.error && failureText(cancel.error, 'The proxy did not cancel the audit'),
  ].filter((e): e is string => Boolean(e));
  const blockedNote = blocked ? <p id={blockedId} role="note" className="next-caption">{blocked}</p> : null;
  const now = Date.now();

  let body;
  if (state === 'running') {
    body = <RunningGroup label={runLabel} scanned={s.progress_scanned} total={s.progress_total} phase={s.phase} onCancel={cancelling ? undefined : stop} />;
  } else if (state === 'cancelled' || state === 'failed') {
    body = (
      <BoxedGroup level={2} title={state === 'cancelled' ? 'Verification Cancelled' : 'Verification Failed'} caption={state === 'cancelled' ? 'The audit was cancelled before it finished' : fieldSentence(s.error || 'The audit could not complete')}>
        <ActionRow label={state === 'cancelled' ? 'Run Verification' : 'Retry'} onPress={run} isDisabled={blocked !== null || start.isPending} describedBy={blocked ? blockedId : undefined} />
      </BoxedGroup>
    );
  } else if (state === 'idle') {
    body = (
      <BoxedGroup level={2} title="Audit Replication Parity" caption="The audit runs in the background and keeps its result: leave this page and come back. It does not read the bytes of the destination">
        <ActionRow label="Run Audit" onPress={run} isDisabled={blocked !== null || start.isPending} describedBy={blocked ? blockedId : undefined} />
      </BoxedGroup>
    );
  } else if (outcome) {
    const v = verdictOf(outcome);
    const rows = findingRows(outcome);
    const diffs = differenceRows(outcome);
    const tally = actionableText(outcome);
    const attempt = running ? null : lastAttemptText(s, outcome.scanned_at, now);
    const green = outcome.in_sync && !running;
    const size = sizeOnlyNote(outcome);
    body = (
      <>
        {running && (
          <RunningGroup
            label={runLabel}
            scanned={s.progress_scanned}
            total={s.progress_total}
            phase={s.phase}
            onCancel={cancelling ? undefined : stop}
            previous={`The result below is from ${provenanceLines(outcome, now)[0].replace('Checked ', '')} and is being refreshed`}
          />
        )}
        {attempt && <Banner>{attempt}</Banner>}
        <div aria-busy={running || undefined} className={running ? 'next-dimmed' : undefined}>
          <BoxedGroup level={2} title="Result" caption={`${ruleContextText(outcome)}. ${provenanceLines(outcome, now).join('. ')}`}>
            <PropertyRow label="Verdict" value={<StatusText tone={v.tone}>{v.headline}</StatusText>} below={v.body} />
            <PropertyRow label="Matched" value={`${outcome.matched.toLocaleString()} of ${outcome.source_objects.toLocaleString()}`} />
            {diffs.map((d) => <PropertyRow key={d.label} label={d.label} value={<StatusText tone={d.tone}>{d.value}</StatusText>} />)}
            {!running && <ActionRow label={outcome.in_sync ? 'Re-Audit' : 'Audit Again'} onPress={run} isDisabled={blocked !== null || start.isPending} describedBy={blocked ? blockedId : undefined} />}
          </BoxedGroup>
          {tally && <p className="next-caption">{tally}</p>}
          {green && <p className="next-caption">This audit compares recorded metadata and does not read the bytes of the destination. A byte-level check, which restores a sample of objects and hashes them again, is not available yet</p>}
          <UnreadGroup outcome={outcome} blocked={blocked} onRecheck={recheck} />
          {size && <BoxedGroup level={2} title={size.title} caption={size.text}>{null}</BoxedGroup>}
          {!outcome.in_sync && rows.length > 0 && (
            <BoxedGroup level={2} title="Differences" caption={findingsCaption(outcome, rows)}>
              {rows.map((r) => (
                <PropertyRow
                  key={r.id}
                  label={r.key}
                  value={<StatusText tone={r.issue.tone}>{r.issue.label}</StatusText>}
                  below={
                    <span className="next-lines">
                      <span>{r.why}</span>
                      <span>{r.fix.how ? `${r.fix.label}: ${r.fix.how}` : r.fix.label}</span>
                    </span>
                  }
                />
              ))}
              {offersRunNow(rows) && <ActionRow label={runNow.isPending || pending ? 'Running the Rule…' : 'Run the Rule Now'} onPress={runRule} />}
            </BoxedGroup>
          )}
          {!outcome.in_sync && rows.length === 0 && (outcome.unresolved ?? 0) === 0 && size === null && (
            <BoxedGroup level={2} title="Differences"><EmptyRow>No sampled differences</EmptyRow></BoxedGroup>
          )}
        </div>
      </>
    );
  }

  return (
    <>
      {head}
      {ruleMissing && (
        <Banner action={<Link className="kit-btn" href={LIST_HREF}>Show All Rules</Link>}>{`No replication rule is named “${rule}”. It was renamed or deleted, or the link is wrong`}</Banner>
      )}
      {errors.map((e) => <Banner key={e}>{fieldSentence(e)}</Banner>)}
      {pending && <Banner>Run started: the audit starts again when the run ends</Banner>}
      {blockedNote}
      {body}
    </>
  );
}
