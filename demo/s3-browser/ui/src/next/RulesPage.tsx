import { useCallback, useEffect, useRef, useState } from 'react';
import { useQuery, useQueryClient } from '@tanstack/react-query';
import { ConfigConflictError, getJob, getJobRuns, getSectionVersioned, killRun, runJobAction, SectionVersionMissingError, type LifecycleRuleConfig, type ReplicationRuleConfig, type SectionRead, type StorageSectionBody } from '../adminApi';
import { applySection } from '../applySection';
import { ApiError, isSessionExpired } from '../errorHandling';
import { isGone, isStateChanged } from '../adminFailure';
import type { JobRow, PeerRun } from '../jobsView';
import { useBucketOrigins } from '../queries/backends';
import { useJobs } from '../queries/jobs';
import { qk } from '../queries/keys';
import { ActionRow, BoxedGroup, ButtonRow, EmptyRow, LinkRow, PropertyRow, SwitchRow } from '../kit/BoxedList';
import { Button } from '../kit/Button';
import { Dialog, type DialogTarget } from '../kit/Dialog';
import type { MenuEntry } from '../kit/logic';
import { MenuButton } from '../kit/Menu';
import { Banner } from '../kit/Shell';
import { LoadingState, Placeholder } from '../kit/StatePage';
import { StatusText } from '../kit/Status';
import { useToast } from '../kit/toastContext';
import { failureToast, failureSentence } from './errorText';
import { LifecyclePreviewDialog, LifecycleRuleDialog, ReplicationRuleDialog, RuleHistoryDialog, TickDialog } from './RuleDialogs';
import { acceptedRunId, endedTone, failedRunEvent, runStateText, runWatched, stepRun, type RunEvent, type RunState } from './ruleRun';
import {
  deleteRuleText,
  duplicateOf,
  effectiveTick,
  failureText,
  lastRunText,
  lifecycleSummary,
  liveCopiesText,
  missingRuleText,
  nextRunLine,
  pauseText,
  peerRunsText,
  renameBlock,
  ruleFilterOf,
  ruleInQuery,
  replicationRunAsk,
  replicationSummary,
  resumeAsk,
  ruleState,
  runBlock,
  RUN_NOW,
  stopText,
  storedLifecycle,
  storedReplication,
  switchOnEffect,
  visibleRules,
  withRule,
  type RuleContext,
  type RuleKind,
} from './rulesView';
import { FilterField } from './ListParts';
import { leafCaption, ruleHref, settingsHref, verifyHref } from './settingsNav';
import { VerifyPage } from './VerifyPage';
import { verifyInQuery } from './verifyPageView';
import { byName, checkListRow, EditGoneError, ListChangedError, openEdit, readRowAgain, RowBase, saveRow, sectionListTarget, throwIfRefused, writeList, type EditBase, type RowWrite, type Tick, type Versioned } from './settingWrite';
import { HeldDialog } from './HeldDialog';
import type { Held } from './heldRow';
import { useHeldRow } from './useHeldRow';
import { useRowDialog } from './rowDialog';
import { useInstantSetting, usePageWrites } from './useSettingWrite';
import { withParams } from '../nextUi';
import { listCount } from '../utils';
import { WriteBanner } from './WriteBanner';

type Rule = ReplicationRuleConfig | LifecycleRuleConfig;
type Section = { enabled?: boolean; tick_interval?: string; rules?: Rule[] };
/** The version of a rule list write: the section read that the list came from. */
type Read = SectionRead<unknown> | null;
// The open rule dialog: `base` null is Add or Duplicate; else what Edit merges onto (one read: rule and version).
type Edit = { base: EditBase<Rule, Read> | null; start?: Rule } | null;
/** A confirmation: its words and its work; the work answers a sentence when it failed. */
type Ask = { title: string; verb: string; busy: string; target: DialogTarget; text: string | string[]; destructive: boolean; work: () => Promise<string | null> } | null;

/** The storage section with its version: rule lists, switches and ticks are parts of it (one If-Match for all). */
const STORAGE_SECTION_KEY = [...qk.config(), 'section', 'storage'] as const;

const TEXT: Record<RuleKind, { title: string; path: string; switchTitle: string; switchOn: string; switchOff: string; tickTitle: string; defaultOn: boolean; defaultTick: string }> = {
  replication: {
    title: 'Replication',
    path: 'storage/replication',
    switchTitle: 'Run Replication Rules',
    switchOn: 'An enabled rule copies on its schedule. It also copies new writes that go through this proxy',
    switchOff: 'No rule starts, on schedule or on writes, and Run Now is refused. A run in progress stops at its next check',
    tickTitle: 'Check Every',
    defaultOn: true,
    defaultTick: '30s',
  },
  lifecycle: {
    title: 'Lifecycle',
    path: 'storage/lifecycle',
    switchTitle: 'Run Lifecycle Rules',
    switchOn: 'An enabled rule runs on its schedule',
    switchOff: 'No rule starts, and Run Now is refused. A run in progress stops at its next check',
    tickTitle: 'Run Each Rule Every',
    defaultOn: false,
    defaultTick: '1h',
  },
};

const NOT_SAVED = 'The rule is not saved yet';
const GONE = 'The rule changed or was removed in the meantime, so nothing was saved';
const DIALOG_CHANGED = 'The storage settings changed in another tab or by another admin, so nothing was saved';
const CHANGED = 'The storage settings changed in another tab or by another admin, so nothing was saved. The page now shows the current settings. Check them, then make your change again';
const RULE_CHANGED = 'The rule changed in another tab or by another admin, so nothing was sent. Look at it again';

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

/** The rule state of the jobs API now, as a rename is judged; null: the proxy has no row of it. */
async function freshRow(kind: RuleKind, name: string): Promise<RuleContext['row']> {
  try {
    const r = await getJob(jobId(kind, name));
    return { next_due_at: r.next_due_at, status: r.status, paused: r.paused };
  } catch (e) {
    if (e instanceof ApiError && e.status === 404) return null;
    throw e;
  }
}

/** The rule as stored now, normalised as the page shows it; it throws when it is not `rule` any more. */
async function sameAsStored(kind: RuleKind, rule: Rule, stored: (rules: Rule[] | undefined) => Rule[]) {
  const fresh = await getSectionVersioned<StorageSectionBody | null>('storage');
  if (!sameRule(stored((fresh.body?.[kind] as Section | undefined)?.rules).find((r) => r.name === rule.name), rule)) throw new Error(RULE_CHANGED);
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
function RulesView({ kind, search, navigate, onSessionExpired }: { kind: RuleKind; search: string; navigate: (url: string, opts?: { replace?: boolean }) => void; onSessionExpired: () => void }) {
  const t = TEXT[kind];
  const toast = useToast();
  const qc = useQueryClient();
  const page = usePageWrites(onSessionExpired);
  const storage = useStorageSection(onSessionExpired);
  const jobs = useJobs();
  const origins = useBucketOrigins();
  // The URL's rule is the key: Back or another rule ends the session of the open editor.
  const dialog = useRowDialog<NonNullable<Edit>>(ruleInQuery(search, kind));
  const edit = dialog.state;
  // The read of the URL's rule as the editor opened it: a later read of the list must not close the editor or change its base.
  const [opened, setOpened] = useState<RowBase<Rule, Read> | null>(null);
  const [tickOpen, setTickOpen] = useState(false);
  const [ask, setAsk] = useState<Ask>(null);
  // Delete Rule: the press checks the rule that the dialog shows; a refusal holds the stored one.
  const deleting = useHeldRow<Rule, RowBase<Rule, Read>>();
  const [preview, setPreview] = useState<{ id: string; name: string; run: boolean; rule: Rule } | null>(null);
  const [history, setHistory] = useState<{ id: string; name: string } | null>(null);
  const [runs, setRuns] = useState<Record<string, RunState | null>>({});
  // One dialog save at a time; a queued one that meets a newer version is refused by If-Match.
  const queue = useRef<Promise<unknown>>(Promise.resolve());

  const step = useCallback((name: string, e: RunEvent) => setRuns((m) => ({ ...m, [name]: stepRun(m[name] ?? null, e) })), []);
  // The section key is under qk.config(), so this also reads the rules again.
  const done = useCallback(() => Promise.all([qc.invalidateQueries({ queryKey: qk.config() }), qc.invalidateQueries({ queryKey: qk.jobs.all() })]), [qc]);

  const data = storage.data;
  const section: Section = (data?.body?.[kind] as Section | undefined) ?? {};
  const on = section.enabled ?? t.defaultOn;
  /** One part of the kind (the switch or the tick), sent alone; then the reads again. */
  const applyPart = async (patch: StorageSectionBody) => {
    // The version in the cache when the write starts: a toast Retry runs after a refetch and must send the new one.
    const read = qc.getQueryData<SectionRead<StorageSectionBody | null>>(STORAGE_SECTION_KEY);
    if (!read) throw new SectionVersionMissingError('storage');
    const answer = await applySection(qc, 'storage', patch, read).catch((e: unknown) => {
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
        description={failureSentence(storage.error ?? jobs.error, 'The rules did not load')}
        action={<Button variant="pill" onPress={() => void Promise.all([storage, jobs].filter((q) => q.error).map((q) => q.refetch()))}>Retry</Button>}
      />
    );
  }

  const stored = (rules: Rule[] | undefined): Rule[] => (kind === 'replication' ? storedReplication(rules as ReplicationRuleConfig[] | undefined) : storedLifecycle(rules as LifecycleRuleConfig[] | undefined));
  const rules = stored(section.rules);
  const q = ruleFilterOf(search);
  const shown = visibleRules(rules, q);
  const rawTick = section.tick_interval ?? t.defaultTick;
  const tick = effectiveTick(kind, rawTick);
  const rows = new Map<string, JobRow>(jobs.data.jobs.filter((j) => j.kind === kind).map((j) => [j.name, j]));
  const now = Date.now();
  const encrypts = (bucket: string) => origins.data?.buckets.find((b) => b.name === bucket)?.effective_encryption?.encrypts ?? null;
  const exists = (bucket: string) => (origins.data ? origins.data.buckets.some((b) => b.name === bucket) : null);
  const ctxOf = (name: string | null): RuleContext => {
    const row = name ? rows.get(name) : undefined;
    return { on, tick, now, encrypts, exists, buckets: origins.data?.buckets.map((b) => b.name) ?? [], row: row ? { next_due_at: row.next_due_at, status: row.status, paused: row.paused } : null };
  };

  const target = sectionListTarget<Rule[], StorageSectionBody | null>(qc, 'storage', (body) => stored((body?.[kind] as Section | undefined)?.rules), (list) => ({ [kind]: { rules: list } }) as StorageSectionBody);
  const rowWrite: RowWrite<Rule, Read> = { target, noun: 'rule', changed: DIALOG_CHANGED, write: (cur, base, merged) => withRule(cur, base.row, merged) };
  /** A dialog save: a change elsewhere keeps the dialog open, with its effect shown again on the fresh list; the user saves again. */
  const saveInDialog = async (base: Versioned<Rule[], Read>, change: (cur: Rule[]) => Rule[] | null, saved: string): Promise<void> => {
    const run = queue.current.then(async () => {
      const answer = await writeList(target, base, change).catch((e: unknown) => {
        if (e instanceof ListChangedError || e instanceof EditGoneError) return e;
        throw e;
      });
      await done();
      if (answer instanceof ListChangedError) throw new Error(CHANGED);
      if (answer instanceof EditGoneError) {
        toast({ title: GONE });
        return;
      }
      page.report(answer);
      toast({ title: saved });
    });
    queue.current = run.catch(() => undefined);
    await run;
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
      // Changed elsewhere (gone, or a 409): the sentence, the dialog closes, the rows read again. THE rule of Pause, Resume and Stop.
      if (isStateChanged(e)) {
        await done();
        toast(failureToast(failureSentence(e, failText)));
        return null;
      }
      return failureSentence(e, failText);
    }
  };

  /** Run Now of `rule` as the user saw it: the proxy runs the stored rule by name, so a changed rule is not sent. */
  const startRun = async (rule: Rule) => {
    const name = rule.name;
    const id = jobId(kind, name);
    let baseline: number;
    try {
      await sameAsStored(kind, rule, stored);
      baseline = (await getJobRuns(id, 1)).runs[0]?.id ?? 0;
    } catch (e) {
      if (isSessionExpired(e)) onSessionExpired();
      else toast(failureToast(failureSentence(e, 'The proxy did not send the rule and its runs, so the run was not started')));
      await done();
      return;
    }
    step(name, { type: 'send', baseline, now: Date.now() });
    try {
      step(name, { type: 'accepted', runId: acceptedRunId(await runJobAction(id, 'run-now')) });
    } catch (e) {
      if (isSessionExpired(e)) onSessionExpired();
      const sentence = failureSentence(e, 'The proxy did not start the run');
      // The row goes with the rule, so its run line cannot carry the sentence: a toast does.
      if (isGone(e)) {
        void done();
        toast({ title: sentence });
      } else step(name, failedRunEvent(e, sentence));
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
      else toast(failureToast(failureSentence(e, 'The proxy did not send the runs of the rule')));
    }
  };
  const askRun = (rule: Rule, row: JobRow | undefined) => {
    if (kind === 'lifecycle') {
      setPreview({ id: jobId(kind, rule.name), name: rule.name, run: true, rule });
      return;
    }
    const e = replicationRunAsk(rule as ReplicationRuleConfig, row, encrypts);
    const verb = RUN_NOW;
    setAsk({ title: `${verb}?`, verb, busy: 'Starting…', target: { kind: 'Rule', name: rule.name }, text: e.lines, destructive: e.destructive, work: async () => { await startRun(rule); return null; } });
  };

  const action = (name: string, a: 'pause' | 'resume', saved: string) =>
    attempt(async () => {
      await runJobAction(jobId(kind, name), a);
      toast({ title: saved });
      await done();
    }, `The proxy did not ${a} the rule`);
  const pauseOrResume = (rule: Rule, row: JobRow) => {
    if (row.paused) {
      const e = kind === 'replication' ? resumeAsk(rule as ReplicationRuleConfig, { on, tick, last: row.status }) : null;
      if (e) setAsk({ title: 'Resume?', verb: 'Resume', busy: 'Resuming…', target: { kind: 'Rule', name: rule.name }, text: e.lines, destructive: true, work: () => action(rule.name, 'resume', `Rule ${rule.name} resumed`) });
      else void action(rule.name, 'resume', `Rule ${rule.name} resumed`).then((err) => err && toast({ title: err }));
    } else if (row.status === 'running') {
      setAsk({ title: 'Pause?', verb: 'Pause', busy: 'Pausing…', target: { kind: 'Rule', name: rule.name }, text: pauseText(kind, true), destructive: false, work: () => action(rule.name, 'pause', `Rule ${rule.name} paused`) });
    } else {
      void action(rule.name, 'pause', `Rule ${rule.name} paused`).then((err) => err && toast({ title: err }));
    }
  };
  /** Stops the run that the row shows, or the run of another proxy instance. */
  const askStop = (rule: Rule, runId: number, peer?: PeerRun) =>
    setAsk({
      title: `Stop the Run${peer ? ` on ${peer.node}` : ''}?`,
      verb: 'Stop Run',
      busy: 'Stopping…',
      target: { kind: 'Rule', name: rule.name },
      text: stopText(kind),
      destructive: false,
      work: () =>
        attempt(async () => {
          await killRun(jobId(kind, rule.name), runId, { instance: peer?.instance });
          toast({ title: `Stop of ${rule.name} requested` });
          await done();
        }, 'The proxy did not stop the run'),
    });
  const askDelete = (rule: Rule) => {
    const base = RowBase.of({ value: rules, version: data }, byName<Rule>(rule.name));
    if (base) deleting.open(base.row, base, undefined);
  };
  /** The delete route takes no version: a fresh read must still show the rule that the dialog shows. */
  const pressDelete = async (h: Held<Rule, RowBase<Rule, Read>>) => {
    try {
      await checkListRow(rowWrite, h);
      await runJobAction(jobId(kind, h.row.name), 'delete');
    } finally {
      await done();
    }
    toast({ title: `Rule ${h.row.name} deleted` });
  };
  const deleteFailed = (e: unknown): string | null => {
    if (isSessionExpired(e)) {
      onSessionExpired();
      return null;
    }
    if (isGone(e)) {
      deleting.close();
      toast(failureToast(failureSentence(e, 'The proxy did not delete the rule')));
      return null;
    }
    return failureSentence(e, 'The proxy did not delete the rule');
  };
  const setSwitch = (value: boolean) => {
    const lines = value ? switchOnEffect(kind, rules, new Map([...rows].map(([k, r]) => [k, { next_due_at: r.next_due_at, status: r.status }])), { tick, now, encrypts }) : [];
    if (lines.length === 0) {
      void switchSetting.set(value);
      return;
    }
    setAsk({ title: `Turn ${t.title} On?`, verb: 'Turn On', busy: 'Turning on…', target: { kind: 'Switch', name: t.switchTitle }, text: lines, destructive: true, work: async () => { await switchSetting.set(true); return null; } });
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
    const stoppable = row?.status === 'running' ? row.run_id : undefined;
    return [
      [
        { id: 'edit', label: 'Edit Rule…', onAction: () => navigate(ruleHref(kind, rule.name), { replace: true }) },
        { id: 'duplicate', label: 'Duplicate Rule…', onAction: () => dialog.open({ base: null, start: duplicateOf(rule, rules) }) },
      ],
      [
        { id: 'run', label: `${RUN_NOW}…`, disabledReason: block ?? undefined, onAction: () => askRun(rule, row) },
        ...(kind === 'lifecycle' ? [{ id: 'preview', label: 'Preview…', disabledReason: row ? undefined : NOT_SAVED, onAction: () => setPreview({ id, name: rule.name, run: false, rule }) }] : []),
        ...(state && (state.phase === 'unknown' || state.phase === 'lost') ? [{ id: 'check', label: 'Check Again', onAction: () => void checkAgain(rule.name) }] : []),
        { id: 'runs', label: 'Runs…', onAction: () => setHistory({ id, name: rule.name }) },
        ...(kind === 'replication' ? [{ id: 'verify', label: 'Verify Copies…', onAction: () => navigate(verifyHref(rule.name)) }] : []),
      ],
      [
        { id: 'pause', label: row?.paused ? (kind === 'replication' && resumeAsk(rule as ReplicationRuleConfig, { on, tick, last: row.status }) ? 'Resume…' : 'Resume') : 'Pause', disabledReason: row ? undefined : NOT_SAVED, onAction: () => row && pauseOrResume(rule, row) },
        { id: 'stop', label: 'Stop Run…', disabledReason: stoppable === undefined ? 'No run is in progress' : undefined, onAction: () => stoppable !== undefined && askStop(rule, stoppable) },
        ...(row?.peer_runs ?? []).filter((p) => p.status === 'running').map((p) => ({ id: `stop-${p.instance}`, label: `Stop Run on ${p.node}…`, onAction: () => askStop(rule, p.run_id, p) })),
      ],
      [{ id: 'delete', label: 'Delete Rule…', onAction: () => askDelete(rule) }],
    ];
  };

  const ruleBelow = (rule: Rule, row: JobRow | undefined) => {
    const lines = [
      kind === 'replication' ? replicationSummary(rule as ReplicationRuleConfig) : lifecycleSummary(rule as LifecycleRuleConfig),
      lastRunText(kind, row, now),
      failureText(row),
      nextRunLine(row, on, now),
      kind === 'replication' ? liveCopiesText(row) : null,
      peerRunsText(row),
    ].filter((l): l is string => Boolean(l));
    return (
      <span className="next-lines">
        {lines.map((l) => <span key={l}>{l}</span>)}
        <RunLine kind={kind} id={jobId(kind, rule.name)} state={runs[rule.name] ?? null} onEvent={(e) => step(rule.name, e)} />
      </span>
    );
  };

  // A rule named in the URL opens its editor; Add and Duplicate are local.
  const wanted = ruleInQuery(search, kind);
  const urlBase = !wanted ? null : opened?.row.name === wanted ? opened : RowBase.of<Rule, Read>({ value: rules, version: data }, byName(wanted));
  if (opened !== urlBase) setOpened(urlBase);
  const urlRule = urlBase?.row ?? null;
  const editing: Edit = edit ?? (urlBase ? { base: openEdit(urlBase) } : null);
  const held = editing?.base ? (editing.base.base?.row ?? editing.base.origin.row) : null;
  const saveRule = async (rule: Rule, ticks: readonly Tick[]) => {
    const claim = dialog.claim();
    // The jobs row can be a poll old: read it again right before the save.
    if (held && held.name !== rule.name) {
      const block = renameBlock(held, rule, await freshRow(kind, held.name));
      if (block) throw new Error(block);
    }
    const ed = editing?.base ?? null;
    if (!ed) {
      await saveInDialog({ value: rules, version: data }, (cur) => withRule(cur, null, rule), `Rule ${rule.name} added`);
      if (claim.live()) closeEdit();
      return;
    }
    // The one row save: the draft merged onto the dialog's base, sent with the version of that base (never the page's).
    const run = queue.current.then(async () => {
      try {
        page.report(await saveRow(rowWrite, ed, rule, ticks, (base) => claim.set({ base })));
      } catch (e) {
        if (e instanceof Error && (e.cause instanceof ListChangedError || e.cause instanceof EditGoneError)) throw e;
        if (e instanceof ListChangedError) throw new Error(CHANGED, { cause: e });
        if (e instanceof EditGoneError) return void toast({ title: GONE });
        throw e;
      } finally {
        await done();
      }
      toast({ title: `Rule ${rule.name} saved` });
    });
    queue.current = run.catch(() => undefined);
    await run;
    if (claim.live()) closeEdit();
  };
  const reread = async (draft: Rule): Promise<string | null> => {
    const ed = editing?.base;
    if (!ed) return null;
    const claim = dialog.claim();
    return readRowAgain(rowWrite, ed, draft, (base) => claim.set({ base }));
  };
  const closeEdit = () => {
    dialog.close();
    if (wanted) navigate(withParams(settingsHref({ page: kind }), { q: q || null }), { replace: true });
  };
  const editCtx = ctxOf(held?.name ?? null);
  return (
    <>
      <WriteBanner page={page} />
      {heading}
      {wanted && !urlRule && (
        <Banner action={<Button onPress={() => navigate(settingsHref({ page: kind }), { replace: true })}>Show All Rules</Button>}>{missingRuleText(kind, wanted)}</Banner>
      )}
      <BoxedGroup>
        <SwitchRow title={t.switchTitle} subtitle={switchSetting.value ? t.switchOn : t.switchOff} isSelected={switchSetting.value} isPending={switchSetting.isPending} status={switchSetting.status} onChange={setSwitch} />
        <ButtonRow title={t.tickTitle} subtitle={<code className="kit-mono">{rawTick}{tick !== rawTick.trim() ? ` (the proxy uses ${tick})` : ''}</code>} onPress={() => setTickOpen(true)} />
      </BoxedGroup>

      {rules.length > 0 && <FilterField label="Filter rules" value={q} onChange={(v) => navigate(withParams(settingsHref({ page: kind }), { q: v || null }), { replace: true })} />}
      <BoxedGroup level={2} title="Rules" caption={rules.length > 0 && shown.length > 0 ? listCount(shown.length, rules.length, 'rule') : undefined}>
        {/* First, so a list of 50 rules keeps it in reach. */}
        <ActionRow icon="add" label="Add Rule…" onPress={() => dialog.open({ base: null })} />
        {rules.length === 0 && <EmptyRow>No rules</EmptyRow>}
        {rules.length > 0 && shown.length === 0 && <EmptyRow>{`No rule name, bucket or prefix contains “${q}”`}</EmptyRow>}
        {rules.length > 0 && shown.length === 0 && <ActionRow label="Clear Filter" onPress={() => navigate(settingsHref({ page: kind }), { replace: true })} />}
        {shown.map((rule) => {
          const row = rows.get(rule.name);
          const s = ruleState(row, on);
          return <PropertyRow key={rule.name} label={rule.name} value={<StatusText tone={s.tone}>{s.text}</StatusText>} below={ruleBelow(rule, row)} action={<MenuButton label={`${rule.name} Menu`} icon="more" sections={menu(rule, row)} />} />;
        })}
      </BoxedGroup>
      <BoxedGroup>
        <LinkRow href={settingsHref({ page: 'jobs' })} title="All Jobs and Runs" />
      </BoxedGroup>
      <p className="next-caption">
        With several proxy instances and no coordination bucket, each instance runs the rules on its own, and Pause, Resume and Stop Run act on this proxy instance only
      </p>

      {editing && kind === 'replication' && (
        <ReplicationRuleDialog edit={editing.base as EditBase<ReplicationRuleConfig, Read> | null} start={editing.start as ReplicationRuleConfig | undefined} rules={rules as ReplicationRuleConfig[]} ctx={editCtx} save={saveRule} reread={reread} onClose={closeEdit} onSessionExpired={onSessionExpired} />
      )}
      {editing && kind === 'lifecycle' && (
        <LifecycleRuleDialog edit={editing.base as EditBase<LifecycleRuleConfig, Read> | null} start={editing.start as LifecycleRuleConfig | undefined} rules={rules as LifecycleRuleConfig[]} ctx={editCtx} save={saveRule} reread={reread} onClose={closeEdit} onSessionExpired={onSessionExpired} />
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
                  await startRun(preview.rule);
                }
              : undefined
          }
        />
      )}
      {history && <RuleHistoryDialog kind={kind} id={history.id} name={history.name} onClose={() => setHistory(null)} />}
      <HeldDialog
        held={deleting}
        spec={(rule) => ({ title: 'Delete Rule?', verb: 'Delete Rule', busy: 'Deleting…', target: { kind: 'Rule', name: rule.name }, destructive: true, body: <p>{`${deleteRuleText(kind)}.`}</p> })}
        onAction={pressDelete}
        options={{ gone: (message) => toast(failureToast(message)), fail: deleteFailed }}
      />
      <Dialog isOpen={ask !== null} title={ask?.title ?? ''} actionLabel={ask?.verb ?? ''} destructive={ask?.destructive ?? false} target={ask?.target ?? { kind: 'Rule', name: '' }} busyLabel={ask?.busy ?? ''} onCancel={() => setAsk(null)} onAction={confirm}>
        {[ask?.text ?? ''].flat().map((t) => <p key={t}>{t.endsWith('.') ? t : `${t}.`}</p>)}
      </Dialog>
    </>
  );
}

type RulesViewProps = { search: string; navigate: (url: string, opts?: { replace?: boolean }) => void; onSessionExpired: () => void };

export function ReplicationView(props: RulesViewProps) {
  const verify = verifyInQuery(props.search);
  if (verify) return <VerifyPage key={verify} rule={verify} onSessionExpired={props.onSessionExpired} />;
  return <RulesView kind="replication" {...props} />;
}

export function LifecycleView(props: RulesViewProps) {
  return <RulesView kind="lifecycle" {...props} />;
}
