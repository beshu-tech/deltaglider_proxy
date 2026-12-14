import { useCallback, useEffect, useRef, useState } from 'react';
import { useQuery, useQueryClient } from '@tanstack/react-query';
import { ConfigConflictError, getJobRuns, getSectionVersioned, runJobAction, type LifecycleRuleConfig, type ReplicationRuleConfig, type StorageSectionBody } from '../adminApi';
import { applySection } from '../applySection';
import { isSessionExpired } from '../errorHandling';
import type { JobRow } from '../jobsView';
import { useBucketOrigins } from '../queries/backends';
import { useJobs } from '../queries/jobs';
import { qk } from '../queries/keys';
import { ActionRow, BoxedGroup, ButtonRow, EmptyRow, LinkRow, PropertyRow, SwitchRow } from '../kit/BoxedList';
import { Button } from '../kit/Button';
import { Dialog } from '../kit/Dialog';
import type { MenuEntry } from '../kit/logic';
import { MenuButton } from '../kit/Menu';
import { LoadingState, Placeholder } from '../kit/StatePage';
import { StatusText } from '../kit/Status';
import { useToast } from '../kit/toastContext';
import { failureText } from './errorText';
import { LifecyclePreviewDialog, LifecycleRuleDialog, ReplicationRuleDialog, RuleHistoryDialog, TickDialog } from './RuleDialogs';
import { acceptedRunId, endedTone, failedRunEvent, runStateText, runWatched, stepRun, type RunEvent, type RunState } from './ruleRun';
import {
  deleteRuleText,
  duplicateOf,
  effectiveTick,
  lastRunText,
  lifecycleSummary,
  liveCopiesText,
  nextRunLine,
  pauseText,
  replicationRunAsk,
  replicationSummary,
  ruleState,
  runBlock,
  runLabel,
  stopText,
  storedLifecycle,
  storedReplication,
  switchOnEffect,
  withRule,
  type RuleContext,
  type RuleKind,
} from './rulesView';
import { classicPage, leafCaption } from './settingsNav';
import { sectionListTarget, throwIfRefused } from './settingWrite';
import { useInstantSetting, usePageWrites } from './useSettingWrite';
import { fieldSentence } from './usersView';
import { WriteBanner } from './WriteBanner';

type Rule = ReplicationRuleConfig | LifecycleRuleConfig;
type Section = { enabled?: boolean; tick_interval?: string; rules?: Rule[] };
type Edit = { held: Rule | null; start?: Rule } | null;
/** A confirmation: its words and its work; the work answers a sentence when it failed. */
type Ask = { title: string; verb: string; busy: string; text: string; destructive: boolean; work: () => Promise<string | null> } | null;

/** The storage section with its version: rule lists, switches and ticks are parts of it (one If-Match for all). */
const STORAGE_SECTION_KEY = [...qk.config(), 'section', 'storage'] as const;

const TEXT: Record<RuleKind, { title: string; path: string; switchTitle: string; switchOn: string; switchOff: string; tickTitle: string; defaultOn: boolean; defaultTick: string }> = {
  replication: {
    title: 'Replication',
    path: 'storage/replication',
    switchTitle: 'Run Replication Rules',
    switchOn: 'Rules that are on copy on schedule and copy new writes through this proxy',
    switchOff: 'No rule copies, on schedule or on writes, and Run Now is refused',
    tickTitle: 'Check Every',
    defaultOn: true,
    defaultTick: '30s',
  },
  lifecycle: {
    title: 'Lifecycle',
    path: 'storage/lifecycle',
    switchTitle: 'Run Lifecycle Rules',
    switchOn: 'Rules that are on run on schedule',
    switchOff: 'No rule runs, and Run Now is refused',
    tickTitle: 'Run Each Rule Every',
    defaultOn: false,
    defaultTick: '1h',
  },
};

const CONFLICT = 'This change is not saved: the storage settings changed in another tab or by another admin';
const GONE = 'The rule changed or was removed in the meantime, so nothing was saved';
const CHANGED = 'The storage settings changed in another tab or by another admin, so nothing was saved. Look again, then retry';

const jobId = (kind: RuleKind, name: string) => `${kind}:${name}`;
const sameRule = (a: Rule | undefined, b: Rule) => a !== undefined && JSON.stringify(a) === JSON.stringify(b);

/** The run line of one rule: it reads the runs while the run may come or goes on, and steps the state with each read. */
function RunLine({ kind, id, state, onEvent }: { kind: RuleKind; id: string; state: RunState | null; onEvent: (e: RunEvent) => void }) {
  const watched = runWatched(state);
  const runs = useQuery({ queryKey: [...qk.jobs.runs(id), 'watch'], queryFn: () => getJobRuns(id, 5), enabled: watched, refetchInterval: watched ? 2000 : false, gcTime: 0 });
  const latest = useRef(onEvent);
  useEffect(() => {
    latest.current = onEvent;
  });
  useEffect(() => {
    if (runs.data && watched) latest.current({ type: 'runs', runs: runs.data.runs, now: Date.now() });
  }, [runs.data, runs.dataUpdatedAt, watched]);
  const text = runStateText(kind, state);
  if (!text || !state) return null;
  const tone = state.phase === 'ended' ? endedTone(state.run) : state.phase === 'refused' ? 'bad' : state.phase === 'unknown' || state.phase === 'lost' ? 'warn' : 'neutral';
  return <span role="status"><StatusText tone={tone}>{text}</StatusText></span>;
}

function useStorageSection(onSessionExpired: () => void) {
  const query = useQuery({ queryKey: STORAGE_SECTION_KEY, queryFn: () => getSectionVersioned<StorageSectionBody | null>('storage') });
  const expired = isSessionExpired(query.error);
  useEffect(() => {
    if (expired) onSessionExpired();
  }, [expired, onSessionExpired]);
  return query;
}

/** Settings › Replication or › Lifecycle: the switch and tick of the kind, and its rules with their runs. */
function RulesView({ kind, onSessionExpired }: { kind: RuleKind; onSessionExpired: () => void }) {
  const t = TEXT[kind];
  const toast = useToast();
  const qc = useQueryClient();
  const page = usePageWrites(onSessionExpired);
  const storage = useStorageSection(onSessionExpired);
  const jobs = useJobs();
  const origins = useBucketOrigins();
  const [edit, setEdit] = useState<Edit>(null);
  const [tickOpen, setTickOpen] = useState(false);
  const [ask, setAsk] = useState<Ask>(null);
  const [preview, setPreview] = useState<{ id: string; name: string; run: boolean } | null>(null);
  const [history, setHistory] = useState<{ id: string; name: string } | null>(null);
  const [runs, setRuns] = useState<Record<string, RunState | null>>({});
  // One write at a time: the next one starts from the list the last one left.
  const queue = useRef<Promise<unknown>>(Promise.resolve());

  const step = useCallback((name: string, e: RunEvent) => setRuns((m) => ({ ...m, [name]: stepRun(m[name] ?? null, e) })), []);
  // The section key is under qk.config(), so this also reads the rules again.
  const done = useCallback(() => Promise.all([qc.invalidateQueries({ queryKey: qk.config() }), qc.invalidateQueries({ queryKey: qk.jobs.all() })]), [qc]);

  const data = storage.data;
  const section: Section = (data?.body?.[kind] as Section | undefined) ?? {};
  const on = section.enabled ?? t.defaultOn;
  /** One part of the kind (the switch or the tick), sent alone with the version the page shows; then the reads again. */
  const applyPart = async (patch: StorageSectionBody) => {
    const answer = await applySection(qc, 'storage', patch, data?.version ?? null).catch((e: unknown) => {
      if (e instanceof ConfigConflictError) return null;
      throw e;
    });
    await done();
    if (answer === null) throw new Error(CHANGED);
    return answer;
  };
  const switchSetting = useInstantSetting(
    on,
    page,
    (value: boolean) => applyPart({ [kind]: { enabled: value } }),
    `The proxy did not turn ${t.title.toLowerCase()} ${on ? 'off' : 'on'}`,
  );

  const heading = (
    <header className="next-pagehead">
      <div className="next-viewhead">
        <h1 className="next-title" tabIndex={-1}>{t.title}</h1>
      </div>
      <p className="next-caption">{leafCaption(t.path)}</p>
    </header>
  );
  if (storage.isLoading || jobs.isLoading) return <LoadingState label={`Loading the ${t.title.toLowerCase()} rules`} heading={t.title} />;
  if (!data || !jobs.data) {
    return (
      <Placeholder
        level={1}
        icon="warning"
        title={`${t.title} Cannot Be Loaded`}
        description={fieldSentence(failureText(storage.error ?? jobs.error, 'The proxy did not answer'))}
        action={<Button variant="pill" onPress={() => void Promise.all([storage, jobs].filter((q) => q.error).map((q) => q.refetch()))}>Retry</Button>}
      />
    );
  }

  const stored = (rules: Rule[] | undefined): Rule[] => (kind === 'replication' ? storedReplication(rules as ReplicationRuleConfig[] | undefined) : storedLifecycle(rules as LifecycleRuleConfig[] | undefined));
  const rules = stored(section.rules);
  const rawTick = section.tick_interval ?? t.defaultTick;
  const tick = effectiveTick(kind, rawTick);
  const rows = new Map<string, JobRow>(jobs.data.jobs.filter((j) => j.kind === kind).map((j) => [j.name, j]));
  const now = Date.now();
  const encrypts = (bucket: string) => origins.data?.buckets.find((b) => b.name === bucket)?.effective_encryption?.encrypts ?? null;
  const ctxOf = (name: string | null): RuleContext => {
    const row = name ? rows.get(name) : undefined;
    return { on, tick, now, encrypts, row: row ? { next_due_at: row.next_due_at, status: row.status } : null };
  };

  const target = sectionListTarget<Rule[], StorageSectionBody | null>(qc, 'storage', (body) => stored((body?.[kind] as Section | undefined)?.rules), (list) => ({ [kind]: { rules: list } }) as StorageSectionBody);
  const writeRules = async (change: (cur: Rule[]) => Rule[] | null, failText: string, saved: string, inDialog = false): Promise<boolean> => {
    const run = queue.current.then(() => page.list(target, { value: rules, version: data.version }, change, { failText, conflictText: CONFLICT, goneText: GONE, done, inDialog }));
    queue.current = run.catch(() => undefined);
    const ok = await run;
    if (ok) toast({ title: saved });
    return ok;
  };

  /** Work that answers a sentence on failure, for a confirmation. */
  const attempt = async (work: () => Promise<void>, failText: string): Promise<string | null> => {
    try {
      await work();
      return null;
    } catch (e) {
      if (isSessionExpired(e)) {
        onSessionExpired();
        return null;
      }
      return fieldSentence(failureText(e, failText));
    }
  };

  const startRun = async (name: string) => {
    const id = jobId(kind, name);
    let baseline: number;
    try {
      baseline = (await getJobRuns(id, 1)).runs[0]?.id ?? 0;
    } catch (e) {
      if (isSessionExpired(e)) onSessionExpired();
      else toast({ title: fieldSentence(failureText(e, 'The proxy did not send the runs of the rule, so the run was not started')) });
      return;
    }
    step(name, { type: 'send', baseline, now: Date.now() });
    try {
      step(name, { type: 'accepted', runId: acceptedRunId(await runJobAction(id, 'run-now')) });
    } catch (e) {
      if (isSessionExpired(e)) onSessionExpired();
      step(name, failedRunEvent(e, fieldSentence(failureText(e, 'The proxy did not start the run'))));
    }
    void qc.invalidateQueries({ queryKey: qk.jobs.all() });
  };
  /** Reads the runs once: after no answer, or when the run does not show. */
  const checkAgain = async (name: string) => {
    try {
      const r = await getJobRuns(jobId(kind, name), 5);
      step(name, { type: 'runs', runs: r.runs, now: Date.now() });
    } catch (e) {
      if (isSessionExpired(e)) onSessionExpired();
      else toast({ title: fieldSentence(failureText(e, 'The proxy did not send the runs of the rule')) });
    }
  };
  const askRun = (rule: Rule, row: JobRow | undefined) => {
    if (kind === 'lifecycle') {
      setPreview({ id: jobId(kind, rule.name), name: rule.name, run: true });
      return;
    }
    const e = replicationRunAsk(rule as ReplicationRuleConfig, row, encrypts);
    const verb = runLabel(kind, row);
    if (!e) void startRun(rule.name);
    else setAsk({ title: `${verb} ${rule.name}?`, verb, busy: 'Starting…', text: e.lines.join('. '), destructive: e.destructive, work: async () => { await startRun(rule.name); return null; } });
  };

  const action = (name: string, a: 'pause' | 'resume' | 'kill', saved: string) =>
    attempt(async () => {
      await runJobAction(jobId(kind, name), a);
      toast({ title: saved });
      await done();
    }, `The proxy did not ${a === 'kill' ? 'stop the run' : a} the rule`);
  const pauseOrResume = (rule: Rule, row: JobRow) => {
    if (row.paused) {
      void action(rule.name, 'resume', `Rule ${rule.name} resumed`).then((err) => err && toast({ title: err }));
    } else if (row.status === 'running') {
      setAsk({ title: `Pause ${rule.name}?`, verb: 'Pause', busy: 'Pausing…', text: pauseText(kind, true), destructive: false, work: () => action(rule.name, 'pause', `Rule ${rule.name} paused`) });
    } else {
      void action(rule.name, 'pause', `Rule ${rule.name} paused`).then((err) => err && toast({ title: err }));
    }
  };
  const askStop = (rule: Rule) =>
    setAsk({ title: `Stop the Run of ${rule.name}?`, verb: 'Stop Run', busy: 'Stopping…', text: stopText(kind), destructive: false, work: () => action(rule.name, 'kill', `Stop of ${rule.name} requested`) });
  const askDelete = (rule: Rule) =>
    setAsk({
      title: `Delete Rule ${rule.name}?`,
      verb: 'Delete Rule',
      busy: 'Deleting…',
      text: deleteRuleText(kind),
      destructive: true,
      work: () =>
        attempt(async () => {
          // The delete route takes no version: a fresh read must still show the rule the user saw.
          const fresh = await getSectionVersioned<StorageSectionBody | null>('storage');
          if (!sameRule(stored((fresh.body?.[kind] as Section | undefined)?.rules).find((r) => r.name === rule.name), rule)) {
            await done();
            throw new Error(GONE);
          }
          await runJobAction(jobId(kind, rule.name), 'delete');
          toast({ title: `Rule ${rule.name} deleted` });
          await done();
        }, 'The proxy did not delete the rule'),
    });
  const setSwitch = (value: boolean) => {
    const lines = value ? switchOnEffect(kind, rules, new Map([...rows].map(([k, r]) => [k, { next_due_at: r.next_due_at, status: r.status }])), { tick, now, encrypts }) : [];
    if (lines.length === 0) {
      void switchSetting.set(value);
      return;
    }
    setAsk({ title: `Turn ${t.title} On?`, verb: 'Turn On', busy: 'Turning on…', text: lines.join('. '), destructive: true, work: async () => { await switchSetting.set(true); return null; } });
  };
  const confirm = async (): Promise<string | null> => {
    if (!ask) return null;
    const err = await ask.work();
    if (!err) setAsk((a) => (a === ask ? null : a));
    return err;
  };

  const menu = (rule: Rule, row: JobRow | undefined): MenuEntry[][] => {
    const state = runs[rule.name] ?? null;
    const block = runBlock(kind, on, row) ?? (state?.phase === 'sending' ? 'Starting' : null);
    const id = jobId(kind, rule.name);
    const active = row !== undefined && (row.status === 'running' || row.status === 'cancelling' || row.status === 'queued');
    return [
      [
        { id: 'edit', label: 'Edit Rule…', onAction: () => setEdit({ held: rule }) },
        { id: 'duplicate', label: 'Duplicate Rule…', onAction: () => setEdit({ held: null, start: duplicateOf(rule, rules) }) },
      ],
      [
        { id: 'run', label: `${runLabel(kind, row)}${kind === 'lifecycle' || replicationRunAsk(rule as ReplicationRuleConfig, row, encrypts) ? '…' : ''}`, isDisabled: block !== null, onAction: () => askRun(rule, row) },
        ...(kind === 'lifecycle' ? [{ id: 'preview', label: 'Preview…', isDisabled: !row, onAction: () => setPreview({ id, name: rule.name, run: false }) }] : []),
        ...(state && (state.phase === 'unknown' || state.phase === 'lost') ? [{ id: 'check', label: 'Check Again', onAction: () => void checkAgain(rule.name) }] : []),
        { id: 'runs', label: 'Runs…', onAction: () => setHistory({ id, name: rule.name }) },
      ],
      [
        { id: 'pause', label: row?.paused ? 'Resume' : 'Pause', isDisabled: !row, onAction: () => row && pauseOrResume(rule, row) },
        { id: 'stop', label: 'Stop Run…', isDisabled: !active || row?.status === 'cancelling', onAction: () => askStop(rule) },
      ],
      [{ id: 'delete', label: 'Delete Rule…', onAction: () => askDelete(rule) }],
    ];
  };

  const ruleBelow = (rule: Rule, row: JobRow | undefined) => {
    const lines = [
      kind === 'replication' ? replicationSummary(rule as ReplicationRuleConfig) : lifecycleSummary(rule as LifecycleRuleConfig),
      lastRunText(row, now),
      nextRunLine(row, on, now),
      kind === 'replication' ? liveCopiesText(row) : null,
    ].filter((l): l is string => Boolean(l));
    return (
      <span className="next-lines">
        {lines.map((l) => <span key={l}>{l}</span>)}
        <RunLine kind={kind} id={jobId(kind, rule.name)} state={runs[rule.name] ?? null} onEvent={(e) => step(rule.name, e)} />
      </span>
    );
  };

  const held = edit?.held ?? null;
  const saveRule = async (rule: Rule) => {
    await writeRules((cur) => withRule(cur, held, rule), 'The proxy did not save the rule', held ? `Rule ${rule.name} saved` : `Rule ${rule.name} added`, true);
    setEdit(null);
  };
  const closeEdit = () => setEdit(null);
  const editCtx = ctxOf(held?.name ?? null);
  return (
    <>
      <WriteBanner page={page} />
      {heading}
      <BoxedGroup>
        <SwitchRow title={t.switchTitle} subtitle={switchSetting.value ? t.switchOn : t.switchOff} isSelected={switchSetting.value} isPending={switchSetting.isPending} status={switchSetting.status} onChange={setSwitch} />
        <ButtonRow title={t.tickTitle} subtitle={<code className="kit-mono">{rawTick}{tick !== rawTick.trim() ? ` (the proxy uses ${tick})` : ''}</code>} onPress={() => setTickOpen(true)} />
      </BoxedGroup>

      <BoxedGroup level={2} title="Rules">
        {rules.length === 0 && <EmptyRow>No rules</EmptyRow>}
        {rules.map((rule) => {
          const row = rows.get(rule.name);
          const s = ruleState(row, on);
          return <PropertyRow key={rule.name} label={rule.name} value={<StatusText tone={s.tone}>{s.text}</StatusText>} below={ruleBelow(rule, row)} action={<MenuButton label={`${rule.name} Menu`} icon="more" sections={menu(rule, row)} />} />;
        })}
        <ActionRow icon="add" label="Add Rule…" onPress={() => setEdit({ held: null })} />
      </BoxedGroup>
      <BoxedGroup>
        <LinkRow href={classicPage('jobs').href} leaves={classicPage('jobs').leaves} title="All Jobs and Runs" />
      </BoxedGroup>
      <p className="next-caption">
        With several proxy instances and no coordination bucket, each instance runs the rules on its own. Stop Run stops a run on this instance only
      </p>

      {edit && kind === 'replication' && (
        <ReplicationRuleDialog held={held as ReplicationRuleConfig | null} start={edit.start as ReplicationRuleConfig | undefined} rules={rules as ReplicationRuleConfig[]} ctx={editCtx} save={saveRule} onClose={closeEdit} onSessionExpired={onSessionExpired} />
      )}
      {edit && kind === 'lifecycle' && (
        <LifecycleRuleDialog held={held as LifecycleRuleConfig | null} start={edit.start as LifecycleRuleConfig | undefined} rules={rules as LifecycleRuleConfig[]} ctx={editCtx} save={saveRule} onClose={closeEdit} onSessionExpired={onSessionExpired} />
      )}
      {tickOpen && (
        <TickDialog
          kind={kind}
          value={rawTick}
          onClose={() => setTickOpen(false)}
          onSessionExpired={onSessionExpired}
          save={async (tickText) => {
            const answer = await applyPart({ [kind]: { tick_interval: tickText } });
            throwIfRefused(answer, 'The proxy did not save the interval');
            page.report(answer);
            setTickOpen(false);
            toast({ title: 'Interval saved' });
          }}
        />
      )}
      {preview && (
        <LifecyclePreviewDialog
          id={preview.id}
          name={preview.name}
          onClose={() => setPreview(null)}
          onSessionExpired={onSessionExpired}
          onRun={
            preview.run
              ? async () => {
                  setPreview(null);
                  await startRun(preview.name);
                }
              : undefined
          }
        />
      )}
      {history && <RuleHistoryDialog kind={kind} id={history.id} name={history.name} onClose={() => setHistory(null)} />}
      <Dialog isOpen={ask !== null} title={ask?.title ?? ''} actionLabel={ask?.verb ?? ''} destructive={ask?.destructive ?? false} busyLabel={ask?.busy ?? ''} onCancel={() => setAsk(null)} onAction={confirm}>
        <p>{ask?.text ?? ''}</p>
      </Dialog>
    </>
  );
}

export function ReplicationView({ onSessionExpired }: { onSessionExpired: () => void }) {
  return <RulesView kind="replication" onSessionExpired={onSessionExpired} />;
}

export function LifecycleView({ onSessionExpired }: { onSessionExpired: () => void }) {
  return <RulesView kind="lifecycle" onSessionExpired={onSessionExpired} />;
}
