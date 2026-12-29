import { useEffect, useId, useState } from 'react';
import { useQuery } from '@tanstack/react-query';
import { getJobFailures, getJobRuns, previewLifecycleJob, type LifecyclePreview, type LifecycleRuleConfig, type ReplicationRuleConfig } from '../adminApi';
import { isSessionExpired } from '../errorHandling';
import { runFailureReason } from '../jobsView';
import { useLifecyclePreviewProgress } from '../queries/jobs';
import { qk } from '../queries/keys';
import { ActionDialog } from '../kit/ActionDialog';
import { BoxedGroup, EmptyRow, EntryRow, LinkRow, PropertyRow, RadioRows, SwitchRow, TextAreaRow } from '../kit/BoxedList';
import { Dialog } from '../kit/Dialog';
import { StatusText } from '../kit/Status';
import { useTouched } from '../kit/useTouched';
import { durationError, LIMITS, limitText } from '../components/jobs/humanDuration';
import { RelativeTime } from '../components/RelativeTime';
import { Callout, DialogError, DialogStatus, Note, ReadAgain, StaleTicks } from './DialogParts';
import type { SectionRead } from '../adminApi';
import { useEditTicks } from './rowTicks';
import type { EditBase, Tick } from './settingWrite';
import { failureText, sentenceText, failureSentence } from './errorText';
import { mayRetry } from './retryOffer';
import { endedText, endedTone } from './ruleRun';
import {
  carryUnknown,
  lifecycleEffect,
  lifecycleErrors,
  lifecycleFormOf,
  lifecycleRuleOf,
  renameBlock,
  previewEffect,
  replicationEffect,
  replicationErrors,
  replicationFormOf,
  replicationRuleOf,
  type Conflict,
  type Effect,
  type LcAction,
  type LifecycleField,
  type LifecycleForm,
  type ReplicationField,
  type ReplicationForm,
  type RuleContext,
  type RuleKind,
} from './rulesView';
import { withParams } from '../nextUi';
import { settingsHref, verifyHref } from './settingsNav';

const CONFLICTS: Array<{ value: Conflict; label: string; subtitle: string }> = [
  { value: 'newer-wins', label: 'Replace when the source is newer', subtitle: 'By creation time; an equal time keeps the destination object' },
  { value: 'content-diff', label: 'Replace when the content differs', subtitle: 'Also when the destination object is newer' },
  { value: 'skip-if-dest-exists', label: 'Never replace', subtitle: 'Only keys that the destination does not hold are copied' },
];
const ACTIONS: Array<{ value: LcAction; label: string; subtitle: string }> = [
  { value: 'delete', label: 'Delete by age', subtitle: 'Deletes each object older than the age you set' },
  { value: 'transition', label: 'Copy or move by age', subtitle: 'Copies each object older than the age to another bucket' },
  { value: 'retain-newest', label: 'Keep the newest', subtitle: 'Keeps a number of the newest objects and deletes the others' },
];

/** The effect of a save, shown before it: one warning with its sentences. */
function EffectNote({ id, effect }: { id: string; effect: Effect | null }) {
  if (!effect || effect.lines.length === 0) return null;
  return effect.destructive ? <Callout id={id}>{effect.lines.join('. ')}</Callout> : <Note id={id}>{effect.lines.join('. ')}</Note>;
}

interface RuleDialogProps<R extends { name: string }> {
  /** What Edit merges onto: the read it opened with and the latest read. Null: a new rule (or a duplicate in `start`). */
  edit: EditBase<R, SectionRead<unknown> | null> | null;
  /** The form's first values: a duplicate starts from its source. */
  start?: R;
  rules: readonly R[];
  ctx: RuleContext;
  /** Throws on failure; the dialog shows it. `ticks`: the fields whose value of yours replaces the other admin's. */
  save: (rule: R, ticks: readonly Tick[]) => Promise<void>;
  /** Reads the stored rule again after a failed read; answers the sentence to show. */
  reread: (draft: R) => Promise<string | null>;
  onClose: () => void;
  onSessionExpired: () => void;
}

/** Read Again of a rule dialog with no base: the sentence goes to the dialog's error line. */
function useReadAgain<R>(reread: (draft: R) => Promise<string | null>, setError: (text: string | null) => void) {
  const [reading, setReading] = useState(false);
  const run = async (draft: R) => {
    setReading(true);
    try {
      setError(await reread(draft));
    } finally {
      setReading(false);
    }
  };
  return { reading, run };
}

function useSave(save: () => Promise<void>, onSessionExpired: () => void) {
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const submit = async () => {
    if (busy) return;
    setBusy(true);
    setError(null);
    try {
      await save();
    } catch (e) {
      if (isSessionExpired(e)) onSessionExpired();
      else setError(failureSentence(e, 'The proxy did not save the rule'));
      setBusy(false);
    }
  };
  return { busy, error, setError, submit };
}

const bad = (text: string | undefined) => (text ? <StatusText tone="bad">{text}</StatusText> : undefined);

/** Add Rule and Edit Rule of replication. A save that deletes, replaces or writes unencrypted says so first. */
export function ReplicationRuleDialog({ edit, start, rules, ctx, save, reread, onClose, onSessionExpired }: RuleDialogProps<ReplicationRuleConfig>) {
  const warning = useId();
  // The latest base; with no fresh read, the rule the dialog opened with (Save waits).
  const held = edit ? (edit.base?.row ?? edit.origin.row) : null;
  const opened = edit?.origin.row ?? start;
  const [form, setForm] = useState<ReplicationForm>(() => replicationFormOf(opened ?? null));
  const { touch, shown } = useTouched<ReplicationField>();
  const rule = carryUnknown('replication', opened, replicationRuleOf(form));
  const errors = { ...replicationErrors(form, rules.filter((r) => r.name !== held?.name).map((r) => r.name), ctx.exists) };
  const blocked = renameBlock(held, rule, ctx.row);
  if (blocked && !errors.name) errors.name = blocked;
  const valid = Object.keys(errors).length === 0;
  const ticks = useEditTicks(edit, rule);
  // The effect of what the save writes: the draft merged onto the base.
  const effect = valid ? replicationEffect(held, ticks.merged, ctx) : null;
  const s = useSave(() => save(rule, ticks.ticks), onSessionExpired);
  const again = useReadAgain(reread, s.setError);
  const set = <K extends keyof ReplicationForm>(k: K, field?: ReplicationField) => (value: ReplicationForm[K]) => {
    setForm((f) => ({ ...f, [k]: value }));
    if (field) touch(field);
    s.setError(null);
  };
  return (
    <ActionDialog
      title={held ? 'Edit Rule' : 'Add Rule'}
      target={held ? { kind: 'Rule', name: held.name } : { kind: 'New', name: 'Rule' }}
      onEscape={onClose}
      cancel={{ label: 'Cancel', onPress: onClose }}
      action={{ label: held ? 'Save Rule' : 'Add Rule', onPress: () => void s.submit(), isDisabled: !valid || ticks.waits || ticks.noBase, isPending: s.busy }}
      describedBy={effect && effect.lines.length > 0 ? warning : undefined}
    >
      <BoxedGroup caption={bad(shown('name', errors.name)) ?? 'Letters, digits and - _ . only. The run history of the rule uses this name'}>
        <EntryRow label="Name" mono isRequired autoFocus value={form.name} onChange={set('name', 'name')} onBlur={() => touch('name')} isInvalid={Boolean(shown('name', errors.name))} placeholder="mirror-releases" />
      </BoxedGroup>
      <BoxedGroup>
        <SwitchRow title="Enabled" subtitle="Off: the rule does not run on schedule nor copy new writes; Run Now still runs it" isSelected={form.enabled} onChange={set('enabled')} />
      </BoxedGroup>
      <BoxedGroup title="Source">
        <EntryRow label="Bucket" help={bad(shown('source', errors.source))} mono isRequired value={form.srcBucket} onChange={set('srcBucket', 'source')} onBlur={() => touch('source')} isInvalid={Boolean(shown('source', errors.source))} placeholder="prod-artifacts" suggestions={ctx.buckets} />
        <EntryRow label="Prefix" help="The objects under the prefix are copied. An empty prefix is the whole bucket" mono value={form.srcPrefix} onChange={set('srcPrefix')} placeholder="builds/releases/" />
      </BoxedGroup>
      <BoxedGroup title="Destination">
        <EntryRow label="Bucket" help={bad(shown('destination', errors.destination))} mono isRequired value={form.dstBucket} onChange={set('dstBucket', 'destination')} onBlur={() => touch('destination')} isInvalid={Boolean(shown('destination', errors.destination))} placeholder="backup-artifacts" suggestions={ctx.buckets} />
        <EntryRow label="Prefix" help="A key keeps its path below the source prefix, under the destination prefix" mono value={form.dstPrefix} onChange={set('dstPrefix')} placeholder="mirror/releases/" />
      </BoxedGroup>
      <BoxedGroup title="When the Destination Holds the Key">
        <RadioRows label="When the Destination Holds the Key" value={form.conflict} onChange={set('conflict')} options={CONFLICTS} />
      </BoxedGroup>
      <BoxedGroup caption="On: the rule deletes each object in the destination scope and filters that the source does not hold, whoever wrote it. A delete through this proxy on the source deletes the copy at the next check. A pass that lists no source object deletes nothing (deletes through this proxy still apply)">
        <SwitchRow title="Delete on Destination" isSelected={form.deletes} onChange={set('deletes')} />
      </BoxedGroup>
      <BoxedGroup title="Filters" intro="One pattern per line, such as **/*.log. With no include pattern, every key is in scope">
        <TextAreaRow label="Include" help={bad(shown('include', errors.include))} mono value={form.include} onChange={set('include', 'include')} onBlur={() => touch('include')} isInvalid={Boolean(shown('include', errors.include))} placeholder="*.zip" />
        <TextAreaRow label="Exclude" help={bad(shown('exclude', errors.exclude))} mono value={form.exclude} onChange={set('exclude', 'exclude')} onBlur={() => touch('exclude')} isInvalid={Boolean(shown('exclude', errors.exclude))} placeholder="*.tmp" />
      </BoxedGroup>
      <BoxedGroup title="Schedule">
        <EntryRow label="Interval" help={bad(shown('interval', errors.interval)) ?? 'A full pass runs this long after the last one. New writes through this proxy are copied at each check'} mono isRequired value={form.interval} onChange={set('interval', 'interval')} onBlur={() => touch('interval')} isInvalid={Boolean(shown('interval', errors.interval))} placeholder="24h" />
        <EntryRow label="Batch Size" help={bad(shown('batch_size', errors.batch_size))} mono isRequired value={form.batch} onChange={set('batch', 'batch_size')} onBlur={() => touch('batch_size')} isInvalid={Boolean(shown('batch_size', errors.batch_size))} placeholder="100" />
      </BoxedGroup>
      <EffectNote id={warning} effect={effect} />
      <StaleTicks conflicts={ticks.conflicts} ticked={ticks.paths} onChange={ticks.setPaths} />
      {ticks.noBase && <ReadAgain onPress={() => void again.run(rule)} isPending={again.reading} />}
      <DialogStatus busy={s.busy} busyText="Saving the rule…" error={s.error} />
    </ActionDialog>
  );
}

/** Add Rule and Edit Rule of lifecycle. A save of a rule that deletes or copies says what and when first. */
export function LifecycleRuleDialog({ edit, start, rules, ctx, save, reread, onClose, onSessionExpired }: RuleDialogProps<LifecycleRuleConfig>) {
  const warning = useId();
  // The latest base; with no fresh read, the rule the dialog opened with (Save waits).
  const held = edit ? (edit.base?.row ?? edit.origin.row) : null;
  const opened = edit?.origin.row ?? start;
  const [form, setForm] = useState<LifecycleForm>(() => lifecycleFormOf(opened ?? null));
  const { touch, shown } = useTouched<LifecycleField>();
  const rule = carryUnknown('lifecycle', opened, lifecycleRuleOf(form));
  const errors = { ...lifecycleErrors(form, rules.filter((r) => r.name !== held?.name).map((r) => r.name)) };
  const blocked = renameBlock(held, rule, ctx.row);
  if (blocked && !errors.name) errors.name = blocked;
  const valid = Object.keys(errors).length === 0;
  const ticks = useEditTicks(edit, rule);
  // The effect of what the save writes: the draft merged onto the base.
  const effect = valid ? lifecycleEffect(held, ticks.merged, ctx) : null;
  const s = useSave(() => save(rule, ticks.ticks), onSessionExpired);
  const again = useReadAgain(reread, s.setError);
  const set = <K extends keyof LifecycleForm>(k: K, field?: LifecycleField) => (value: LifecycleForm[K]) => {
    setForm((f) => ({ ...f, [k]: value }));
    if (field) touch(field);
    s.setError(null);
  };
  const err = (f: LifecycleField) => shown(f, errors[f]);
  return (
    <ActionDialog
      title={held ? 'Edit Rule' : 'Add Rule'}
      target={held ? { kind: 'Rule', name: held.name } : { kind: 'New', name: 'Rule' }}
      onEscape={onClose}
      cancel={{ label: 'Cancel', onPress: onClose }}
      action={{ label: held ? 'Save Rule' : 'Add Rule', onPress: () => void s.submit(), isDisabled: !valid || ticks.waits || ticks.noBase, isPending: s.busy }}
      describedBy={effect && effect.lines.length > 0 ? warning : undefined}
    >
      <BoxedGroup caption={bad(err('name')) ?? 'Letters, digits and - _ . only. The run history of the rule uses this name'}>
        <EntryRow label="Name" mono isRequired autoFocus value={form.name} onChange={set('name', 'name')} onBlur={() => touch('name')} isInvalid={Boolean(err('name'))} placeholder="expire-old" />
      </BoxedGroup>
      <BoxedGroup>
        <SwitchRow title="Enabled" subtitle="Off: the rule does not run, and Run Now is refused" isSelected={form.enabled} onChange={set('enabled')} />
      </BoxedGroup>
      <BoxedGroup title="Scope">
        <EntryRow label="Bucket" help={bad(err('bucket'))} mono isRequired value={form.bucket} onChange={set('bucket', 'bucket')} onBlur={() => touch('bucket')} isInvalid={Boolean(err('bucket'))} placeholder="prod-artifacts" suggestions={ctx.buckets} />
        <EntryRow label="Prefix" help="The objects under the prefix. An empty prefix is the whole bucket" mono value={form.prefix} onChange={set('prefix')} placeholder="builds/releases/" />
      </BoxedGroup>
      <BoxedGroup title="Action">
        <RadioRows label="Action" value={form.action} onChange={set('action')} options={ACTIONS} />
      </BoxedGroup>
      {form.action !== 'retain-newest' && (
        <BoxedGroup caption={bad(err('expire_after')) ?? 'Age counts from when the object was written through the proxy, else from its modification time. A duration such as 30d or 12h'}>
          <EntryRow label="Older Than" mono isRequired value={form.expireAfter} onChange={set('expireAfter', 'expire_after')} onBlur={() => touch('expire_after')} isInvalid={Boolean(err('expire_after'))} placeholder="30d" />
        </BoxedGroup>
      )}
      {form.action === 'transition' && (
        <BoxedGroup title="Destination">
          <EntryRow label="Bucket" help={bad(err('destination'))} mono isRequired value={form.dstBucket} onChange={set('dstBucket', 'destination')} onBlur={() => touch('destination')} isInvalid={Boolean(err('destination'))} placeholder="archive-artifacts" suggestions={ctx.buckets} />
          <EntryRow label="Prefix" help="A copy replaces an object with the same key there, unless it holds the same content" mono value={form.dstPrefix} onChange={set('dstPrefix')} placeholder="archive/releases/" />
          <SwitchRow title="Delete Original" subtitle="After its copy succeeded" isSelected={form.deleteSource} onChange={set('deleteSource')} />
        </BoxedGroup>
      )}
      {form.action === 'retain-newest' && (
        <BoxedGroup intro="An ignored object is never kept nor deleted; empty is no limit. A protected object counts, but this rule does not delete it">
          <EntryRow label="Keep" help={bad(err('count'))} mono isRequired value={form.count} onChange={set('count', 'count')} onBlur={() => touch('count')} isInvalid={Boolean(err('count'))} placeholder="2" />
          <EntryRow label="Ignore Smaller Than (Bytes)" help={bad(err('min_size_bytes'))} mono value={form.minSize} onChange={set('minSize', 'min_size_bytes')} onBlur={() => touch('min_size_bytes')} isInvalid={Boolean(err('min_size_bytes'))} placeholder="0" />
          <EntryRow label="Ignore Younger Than" help={bad(err('min_age'))} mono value={form.minAge} onChange={set('minAge', 'min_age')} onBlur={() => touch('min_age')} isInvalid={Boolean(err('min_age'))} placeholder="1h" />
          <EntryRow label="Protect Younger Than" help={bad(err('protect_younger_than'))} mono value={form.protect} onChange={set('protect', 'protect_younger_than')} onBlur={() => touch('protect_younger_than')} isInvalid={Boolean(err('protect_younger_than'))} placeholder="7d" />
        </BoxedGroup>
      )}
      <BoxedGroup title="Filters" intro="One pattern per line, such as **/*.log. With no include pattern, every key is in scope">
        <TextAreaRow label="Include" help={bad(err('include'))} mono value={form.include} onChange={set('include', 'include')} onBlur={() => touch('include')} isInvalid={Boolean(err('include'))} placeholder="*.zip" />
        <TextAreaRow label="Exclude" help={bad(err('exclude'))} mono value={form.exclude} onChange={set('exclude', 'exclude')} onBlur={() => touch('exclude')} isInvalid={Boolean(err('exclude'))} placeholder="*.tmp" />
      </BoxedGroup>
      <BoxedGroup caption={bad(err('batch_size')) ?? 'Objects per request'}>
        <EntryRow label="Batch Size" mono isRequired value={form.batch} onChange={set('batch', 'batch_size')} onBlur={() => touch('batch_size')} isInvalid={Boolean(err('batch_size'))} placeholder="100" />
      </BoxedGroup>
      <EffectNote id={warning} effect={effect} />
      <StaleTicks conflicts={ticks.conflicts} ticked={ticks.paths} onChange={ticks.setPaths} />
      {ticks.noBase && <ReadAgain onPress={() => void again.run(rule)} isPending={again.reading} />}
      <DialogStatus busy={s.busy} busyText="Saving the rule…" error={s.error} />
    </ActionDialog>
  );
}

const TICK_TEXT: Record<RuleKind, { title: string; caption: string; example: string }> = {
  replication: { title: 'Check Every', caption: `How often the proxy looks for due rules and copies new writes. A duration such as 30s, from ${limitText(LIMITS.replicationTick.min)} to ${limitText(LIMITS.replicationTick.max)}`, example: '30s' },
  lifecycle: { title: 'Run Each Rule Every', caption: `A rule runs again this long after its last run ended. A duration such as 1h or 1d, from ${limitText(LIMITS.lifecycleTick.min)} to ${limitText(LIMITS.lifecycleTick.max)}`, example: '1h' },
};

/** The tick of a kind: a duration, sent alone. */
export function TickDialog({ kind, value, save, onClose, onSessionExpired }: { kind: RuleKind; value: string; save: (tick: string) => Promise<void>; onClose: () => void; onSessionExpired: () => void }) {
  const note = useId();
  const [text, setText] = useState(value);
  const { touch, shown } = useTouched<'tick'>();
  const t = text.trim();
  const error = durationError(t, { limit: kind === 'replication' ? LIMITS.replicationTick : LIMITS.lifecycleTick }) ?? undefined;
  const s = useSave(() => save(t), onSessionExpired);
  return (
    <ActionDialog
      title={TICK_TEXT[kind].title}
      onEscape={onClose}
      cancel={{ label: 'Cancel', onPress: onClose }}
      action={{ label: 'Save', onPress: () => void s.submit(), isDisabled: Boolean(error) || t === value, isPending: s.busy }}
    >
      <BoxedGroup captionId={note} caption={bad(shown('tick', error)) ?? TICK_TEXT[kind].caption}>
        <EntryRow label="Interval" mono isRequired autoFocus value={text} onChange={(v) => { setText(v); touch('tick'); s.setError(null); }} describedBy={note} isInvalid={Boolean(shown('tick', error))} placeholder={TICK_TEXT[kind].example} />
      </BoxedGroup>
      <DialogStatus busy={s.busy} busyText="Saving…" error={s.error} />
    </ActionDialog>
  );
}

const SHOWN_KEYS = 20;

/** Preview of a saved lifecycle rule, from a new walk; with `onRun`, Run Now asks with its counts. */
export function LifecyclePreviewDialog({ id, name, onRun, onClose, onSessionExpired }: { id: string; name: string; onRun?: () => Promise<void>; onClose: () => void; onSessionExpired: () => void }) {
  const [preview, setPreview] = useState<LifecyclePreview | null>(null);
  // `again`: a repeat can end differently (no answer, a 5xx); a refusal such as a missing bucket would answer the same.
  const [failure, setFailure] = useState<{ text: string; again: boolean } | null>(null);
  const error = failure?.text ?? null;
  const [attempt, setAttempt] = useState(0);
  const loading = preview === null && error === null;
  const progress = useLifecyclePreviewProgress(id, loading);
  useEffect(() => {
    let live = true;
    previewLifecycleJob(id, true).then(
      (p) => live && setPreview(p),
      (e: unknown) => {
        if (!live) return;
        if (isSessionExpired(e)) onSessionExpired();
        else setFailure({ text: sentenceText(failureText(e, 'The proxy did not count the objects')), again: mayRetry(e) });
      },
    );
    return () => {
      live = false;
    };
  }, [id, attempt, onSessionExpired]);
  const effect = preview ? previewEffect(preview) : null;
  const scanned = progress.data?.objects_scanned;
  const retry = () => {
    setFailure(null);
    setAttempt((a) => a + 1);
  };
  return (
    <Dialog
      isOpen
      title={onRun ? `Run ${name} Now?` : `Preview of ${name}`}
      onCancel={onClose}
      actionLabel={onRun ? 'Run Now' : failure?.again ? 'Retry' : undefined}
      busyLabel={onRun ? 'Starting…' : undefined}
      isActionDisabled={onRun ? effect === null : false}
      destructive={onRun ? (effect?.destructive ?? true) : false}
      target={{ kind: 'Rule', name }}
      onAction={onRun ? async () => { await onRun(); } : failure?.again ? retry : undefined}
    >
      {loading && <Note role="status">{scanned ? `Counting the objects of the saved rule: ${scanned.toLocaleString('en-US')} read` : 'Counting the objects of the saved rule…'}</Note>}
      {error && <DialogError>{error}</DialogError>}
      {effect && (effect.destructive ? <Callout>{effect.lines.join('. ')}</Callout> : <p>{effect.lines.join('. ')}</p>)}
      {preview && preview.candidates.length > 0 && (
        <>
          <p className="next-caption">{effect && effect.total > Math.min(SHOWN_KEYS, effect.shown) ? `The first ${Math.min(SHOWN_KEYS, effect.shown)} of ${effect.total.toLocaleString('en-US')}` : 'The objects'}</p>
          <ul className="next-keylist">
            {preview.candidates.slice(0, SHOWN_KEYS).map((c) => (
              <li key={`${c.bucket}/${c.key}`}><code className="kit-mono">{c.key}</code></li>
            ))}
          </ul>
        </>
      )}
    </Dialog>
  );
}

const HISTORY_RUNS = 10;

/** The newest runs of a rule, and the views that go deeper. */
export function RuleHistoryDialog({ kind, id, name, onClose }: { kind: RuleKind; id: string; name: string; onClose: () => void }) {
  const runs = useQuery({ queryKey: [...qk.jobs.runs(id), HISTORY_RUNS], queryFn: () => getJobRuns(id, HISTORY_RUNS) });
  const list = runs.data?.runs ?? [];
  // The reason of a failed run: its recorded failures, read once for the rule.
  const failed = list.some((r) => r.status === 'failed' || r.errors > 0);
  const failures = useQuery({ queryKey: qk.jobs.failures(id), queryFn: () => getJobFailures(id), enabled: failed });
  return (
    <Dialog isOpen title={`Runs of ${name}`} onCancel={onClose}>
      <BoxedGroup title="Newest Runs">
        {runs.isLoading && <EmptyRow>Loading the runs</EmptyRow>}
        {runs.error && <EmptyRow>{failureSentence(runs.error, 'The proxy did not send the runs')}</EmptyRow>}
        {runs.data && list.length === 0 && <EmptyRow>No runs</EmptyRow>}
        {list.map((r) => (
          <PropertyRow key={r.id} label={<RelativeTime at={r.started_at * 1000} />} value={<StatusText tone={endedTone(r)}>{r.status === 'running' || r.status === 'queued' || r.status === 'cancelling' ? 'Running' : endedText(kind, r)}</StatusText>} below={[r.triggered_by === 'run-now' ? 'Started by Run Now' : 'Started by the schedule', runFailureReason(r.id, failures.data?.failures ?? [])].filter(Boolean).join('. ')} />
        ))}
      </BoxedGroup>
      <BoxedGroup>
        <LinkRow href={withParams(settingsHref({ page: 'jobs' }), { rule: id })} title="All Runs and Failures" />
        {kind === 'replication' && <LinkRow href={verifyHref(name)} title="Verify the Copies" />}
      </BoxedGroup>
    </Dialog>
  );
}
