// Pure logic of Settings › Replication and › Lifecycle on the new interface: the rule forms, list edits, rows and the words of each change. No React, no I/O.
// Server facts (file:line) are in the tests of each text: src/replication/, src/lifecycle/, src/api/admin/{jobs,replication,lifecycle}.rs.
import type { LifecycleAction, LifecycleRuleConfig, ReplicationRuleConfig } from '../adminApi';
import { actionKind, buildLifecyclePayload, normalizeLifecycle } from '../components/lifecyclePayload';
import { buildReplicationPayload, normalizeReplication } from '../components/replicationPayload';
import { lifecycleRuleErrors, replicationRuleErrors } from '../components/jobs/ruleFieldErrors';
import { lifecycleSkipParts, ruleGlobError } from '../components/jobs/lifecycleText';
import { durationSeconds, LIMITS, limitText } from '../components/jobs/humanDuration';
import type { LifecyclePreview } from '../adminApi';
import { isActiveJobStatus, liveCopySummary, nextRunText, type JobRow } from '../jobsView';
import { formatBytes, relativeTime } from '../utils';
import { copyRuleName } from '../components/ruleClone';
import type { RowForm } from './settingWrite';
import { missingBucketsText } from '../ruleBuckets';
import { normalizePrefix } from '../storagePath';
import { filterItems } from '../masterDetailFilter';
import { failureLine } from '../failureReason';
import { fieldSentence } from './usersView';

export type RuleKind = 'replication' | 'lifecycle';
export type Conflict = ReplicationRuleConfig['conflict'];
export type LcAction = 'delete' | 'retain-newest' | 'transition';

const lines = (text: string) => text.split('\n').map((l) => l.trim()).filter(Boolean);
const same = (a: unknown, b: unknown) => JSON.stringify(a) === JSON.stringify(b);
/** JSON with sorted object keys: a stored rule and a form's rule order them differently. */
const canon = (v: unknown) =>
  JSON.stringify(v, (_k, x: unknown) =>
    x !== null && typeof x === 'object' && !Array.isArray(x) ? Object.fromEntries(Object.entries(x).sort(([a], [b]) => (a < b ? -1 : 1))) : x,
  );

// ── Replication form ─────────────────────────────────────────────

export interface ReplicationForm {
  name: string;
  enabled: boolean;
  srcBucket: string;
  srcPrefix: string;
  dstBucket: string;
  dstPrefix: string;
  interval: string;
  batch: string;
  deletes: boolean;
  conflict: Conflict;
  include: string;
  exclude: string;
}

export function replicationFormOf(r: ReplicationRuleConfig | null): ReplicationForm {
  return {
    name: r?.name ?? '',
    enabled: r?.enabled ?? true,
    srcBucket: r?.source.bucket ?? '',
    srcPrefix: r?.source.prefix ?? '',
    dstBucket: r?.destination.bucket ?? '',
    dstPrefix: r?.destination.prefix ?? '',
    interval: r?.interval ?? '24h',
    batch: String(r?.batch_size ?? 100),
    deletes: r?.replicate_deletes ?? false,
    conflict: r?.conflict ?? 'newer-wins',
    include: (r?.include_globs ?? []).join('\n'),
    exclude: (r?.exclude_globs ?? []).join('\n'),
  };
}

const batchOf = (t: string) => (/^-?\d+$/.test(t.trim()) ? Number(t.trim()) : Number.NaN);

/** The rule a form saves, normalised as the classic payload does (prefixes end in `/`). */
export function replicationRuleOf(f: ReplicationForm): ReplicationRuleConfig {
  return {
    name: f.name.trim(),
    enabled: f.enabled,
    source: { bucket: f.srcBucket.trim(), prefix: normalizePrefix(f.srcPrefix) },
    destination: { bucket: f.dstBucket.trim(), prefix: normalizePrefix(f.dstPrefix) },
    interval: f.interval.trim(),
    batch_size: batchOf(f.batch),
    replicate_deletes: f.deletes,
    conflict: f.conflict,
    include_globs: lines(f.include),
    exclude_globs: lines(f.exclude),
  };
}

// ── Lifecycle form ───────────────────────────────────────────────

export interface LifecycleForm {
  name: string;
  enabled: boolean;
  bucket: string;
  prefix: string;
  action: LcAction;
  expireAfter: string;
  count: string;
  minSize: string;
  minAge: string;
  protect: string;
  dstBucket: string;
  dstPrefix: string;
  deleteSource: boolean;
  include: string;
  exclude: string;
  batch: string;
}

export function lifecycleFormOf(r: LifecycleRuleConfig | null): LifecycleForm {
  const a = r?.action;
  const retain = typeof a === 'object' && a.type === 'retain-newest' ? a : null;
  const move = typeof a === 'object' && a.type !== 'retain-newest' ? a : null;
  return {
    name: r?.name ?? '',
    // Off, as the server's default (config_sections.rs:885-888): a new rule is inert until turned on.
    enabled: r?.enabled ?? false,
    bucket: r?.bucket ?? '',
    prefix: r?.prefix ?? '',
    action: actionKind(a),
    expireAfter: r?.expire_after ?? '30d',
    count: String(retain?.count ?? 2),
    minSize: retain?.qualify?.min_size_bytes ? String(retain.qualify.min_size_bytes) : '',
    minAge: retain?.qualify?.min_age ?? '',
    protect: retain?.protect_younger_than ?? '',
    dstBucket: move?.destination.bucket ?? '',
    dstPrefix: move?.destination.prefix ?? 'archive/',
    deleteSource: Boolean(move?.delete_source_after_success),
    include: (r?.include_globs ?? []).join('\n'),
    exclude: (r?.exclude_globs ?? []).join('\n'),
    batch: String(r?.batch_size ?? 100),
  };
}

function lcActionOf(f: LifecycleForm): LifecycleAction {
  if (f.action === 'delete') return 'delete';
  if (f.action === 'transition') return { type: 'transition', destination: { bucket: f.dstBucket.trim(), prefix: normalizePrefix(f.dstPrefix) }, delete_source_after_success: f.deleteSource };
  const qualify: { min_size_bytes?: number; min_age?: string } = {};
  const size = batchOf(f.minSize);
  if (f.minSize.trim() !== '') qualify.min_size_bytes = size;
  if (f.minAge.trim()) qualify.min_age = f.minAge.trim();
  return {
    type: 'retain-newest',
    count: batchOf(f.count),
    ...(Object.keys(qualify).length > 0 ? { qualify } : {}),
    ...(f.protect.trim() ? { protect_younger_than: f.protect.trim() } : {}),
  };
}

/** The rule a form saves, normalised as the classic payload does. */
export function lifecycleRuleOf(f: LifecycleForm): LifecycleRuleConfig {
  const rule: LifecycleRuleConfig = {
    name: f.name.trim(),
    enabled: f.enabled,
    bucket: f.bucket.trim(),
    prefix: normalizePrefix(f.prefix),
    action: lcActionOf(f),
    include_globs: lines(f.include),
    exclude_globs: lines(f.exclude),
    batch_size: batchOf(f.batch),
  };
  if (f.action !== 'retain-newest') rule.expire_after = f.expireAfter.trim();
  return rule;
}

// ── Field errors ─────────────────────────────────────────────────

export type ReplicationField = 'name' | 'source' | 'destination' | 'interval' | 'batch_size' | 'include' | 'exclude';
export type LifecycleField = 'name' | 'bucket' | 'expire_after' | 'count' | 'min_size_bytes' | 'min_age' | 'protect_younger_than' | 'destination' | 'batch_size' | 'include' | 'exclude';

const clean = (s: string | undefined) => (s ? fieldSentence(s) : undefined);

function globErrors(rule: { name: string; include_globs: string[]; exclude_globs: string[] }): { include?: string; exclude?: string } {
  const out: { include?: string; exclude?: string } = {};
  const inc = ruleGlobError(rule.name, rule.include_globs);
  const exc = ruleGlobError(rule.name, rule.exclude_globs);
  if (inc) out.include = clean(inc);
  if (exc) out.exclude = clean(exc);
  return out;
}

/** The field errors of a replication form: the classic checks (ruleFieldErrors.ts) and the globs. The destination must be a bucket that exists and must not hold the source (the proxy refuses both too). */
export function replicationErrors(f: ReplicationForm, otherNames: readonly string[], exists?: (bucket: string) => boolean | null): Partial<Record<ReplicationField, string>> {
  const rule = replicationRuleOf(f);
  const all = replicationRuleErrors(rule, [rule, ...otherNames.map((name) => ({ ...rule, name }))], exists);
  const out: Partial<Record<ReplicationField, string>> = {};
  for (const k of ['name', 'source', 'destination', 'interval', 'batch_size'] as const) if (all[k]) out[k] = clean(all[k]);
  return { ...out, ...globErrors(rule) };
}

export function lifecycleErrors(f: LifecycleForm, otherNames: readonly string[]): Partial<Record<LifecycleField, string>> {
  const rule = lifecycleRuleOf(f);
  const all = lifecycleRuleErrors(rule, [rule, ...otherNames.map((name) => ({ ...rule, name }))]);
  const out: Partial<Record<LifecycleField, string>> = {};
  for (const k of ['name', 'bucket', 'expire_after', 'count', 'min_size_bytes', 'min_age', 'protect_younger_than', 'destination', 'batch_size'] as const) if (all[k]) out[k] = clean(all[k]);
  return { ...out, ...globErrors(rule) };
}

// ── List edits ───────────────────────────────────────────────────

type Named = { name: string };

/** The stored rules, normalised as the editor saves them, so a rule compares equal to its saved twin. */
export function storedReplication(rules: ReplicationRuleConfig[] | undefined): ReplicationRuleConfig[] {
  const r = buildReplicationPayload(normalizeReplication({ rules }));
  return r.ok ? (r.body.replication?.rules ?? []) : normalizeReplication({ rules }).rules;
}
export function storedLifecycle(rules: LifecycleRuleConfig[] | undefined): LifecycleRuleConfig[] {
  const r = buildLifecyclePayload(normalizeLifecycle({ rules }));
  return r.ok ? (r.body.lifecycle?.rules ?? []) : normalizeLifecycle({ rules }).rules;
}

/**
 * The list after a dialog saved `next` over `held` (null: a new rule, added last). Null when the edit no
 * longer applies: the held rule changed or is gone, or a new name is taken now.
 */
export function withRule<R extends Named>(cur: readonly R[], held: R | null, next: R): R[] | null {
  if (held === null) return cur.some((r) => r.name === next.name) ? null : [...cur, next];
  const i = cur.findIndex((r) => r.name === held.name);
  if (i < 0 || !same(cur[i], held)) return null;
  if (next.name !== held.name && cur.some((r) => r.name === next.name)) return null;
  return cur.map((r, j) => (j === i ? next : r));
}

const FORM_KEYS: Record<RuleKind, readonly string[]> = {
  replication: ['name', 'enabled', 'source', 'destination', 'interval', 'batch_size', 'replicate_deletes', 'conflict', 'include_globs', 'exclude_globs'],
  lifecycle: ['name', 'enabled', 'bucket', 'prefix', 'action', 'expire_after', 'include_globs', 'exclude_globs', 'batch_size'],
};

/** The form's rule with the stored fields the form does not show (strict_content_diff), so a save keeps them. */
export function carryUnknown<R extends object>(kind: RuleKind, held: R | null | undefined, rule: R): R {
  if (!held) return rule;
  const extra = Object.fromEntries(Object.entries(held).filter(([k]) => !FORM_KEYS[kind].includes(k)));
  return { ...extra, ...rule };
}

/** A copy of `rule` under the first free `<name>-copy` name. */
export function duplicateOf<R extends Named>(rule: R, existing: readonly Named[]): R {
  return { ...(JSON.parse(JSON.stringify(rule)) as R), name: copyRuleName(rule.name, existing) };
}

// ── What a rule does, and what a change does ─────────────────────
// Each sentence names its server source in rulesView.test.ts.

const n = (v: number) => v.toLocaleString('en-US');
const place = (bucket: string, prefix: string) => (prefix ? `${bucket}/${prefix}` : `bucket ${bucket}`);
const filtered = (r: { include_globs: string[]; exclude_globs: string[] }) => (r.include_globs.length + r.exclude_globs.length > 0 ? ' that its filters select' : '');

const CONFLICT_TEXT: Record<Conflict, string> = {
  'newer-wins': 'It replaces an object on the destination when the source object was created later',
  'content-diff': 'It replaces an object on the destination whenever the content differs, also when the destination object is newer',
  'skip-if-dest-exists': 'It never replaces an object on the destination',
};

/** What a replication rule does when it runs, in sentences. */
function replicationDoes(r: ReplicationRuleConfig): string[] {
  const src = place(r.source.bucket, r.source.prefix);
  const dst = place(r.destination.bucket, r.destination.prefix);
  const out = [`It copies the objects in ${src}${filtered(r)} to ${dst}`, CONFLICT_TEXT[r.conflict]];
  if (r.replicate_deletes) out.push(`It deletes each object in ${dst} that ${src} does not hold, also objects that other tools wrote there; objects that its filters leave out stay. A delete of a source object through this proxy deletes its copy at the next check`);
  return out;
}

/** What a lifecycle rule does when it runs. */
function lifecycleDoes(r: LifecycleRuleConfig): string {
  const scope = place(r.bucket, r.prefix);
  const a = r.action;
  if (typeof a === 'object' && a.type === 'retain-newest') {
    const protect = a.protect_younger_than ? `, but not one created less than ${a.protect_younger_than} ago` : '';
    const q = a.qualify && (a.qualify.min_size_bytes || a.qualify.min_age) ? ' that its size and age limits count' : '';
    return `It keeps the newest ${n(a.count)} objects in ${scope}${filtered(r)}${q} and deletes the others${protect}`;
  }
  const due = `the objects in ${scope}${filtered(r)} created more than ${r.expire_after ?? ''} ago`;
  if (typeof a === 'object') {
    const dst = place(a.destination.bucket, a.destination.prefix ?? '');
    const copy = `It copies ${due} to ${dst}, and replaces an object there with the same key unless it holds the same content`;
    return a.delete_source_after_success ? `${copy}. It deletes each original after its copy succeeded` : copy;
  }
  return `It deletes ${due}`;
}

/** The facts a change is judged against: the saved switch, tick and row of the rule, and the encryption of buckets. */
export interface RuleContext {
  on: boolean;
  tick: string;
  /** The rule's jobs row (by the name it had); none for a new rule. */
  row: { next_due_at?: number | null; status: string; paused?: boolean } | null;
  now: number;
  /** True: new writes to the bucket are encrypted; null: not known. */
  encrypts: (bucket: string) => boolean | null;
  /** True: the proxy has this bucket; false: it has not; null (or absent): not known. */
  exists?: (bucket: string) => boolean | null;
  /** The buckets of the proxy: the Bucket fields offer them. */
  buckets?: readonly string[];
}

/** One sentence for the named buckets that the proxy does not have; none when all exist or none is known. */
function missingBucketsLine(ctx: RuleContext, buckets: readonly (string | null)[]): string | null {
  const gone = [...new Set(buckets.filter((b): b is string => Boolean(b) && ctx.exists?.(b as string) === false))];
  return missingBucketsText(gone);
}

export interface Effect {
  /** Sentences; empty: nothing to say. */
  lines: string[];
  /** Deletes objects, replaces objects or writes them unencrypted: the save asks with a red verb. */
  destructive: boolean;
}

const lcDeletes = (r: LifecycleRuleConfig) => typeof r.action !== 'object' || r.action.type === 'retain-newest' || Boolean(r.action.delete_source_after_success);
const lcDest = (r: LifecycleRuleConfig) => (typeof r.action === 'object' && r.action.type !== 'retain-newest' ? r.action.destination.bucket : null);
/** The fields that decide what a run acts on: anything but the name, the switch and the batch size. */
const reach = (r: object) => canon({ ...r, name: '', enabled: true, batch_size: 0 });

function plaintextLine(src: string, dst: string | null, encrypts: RuleContext['encrypts']): string | null {
  if (!dst || encrypts(src) !== true || encrypts(dst) !== false) return null;
  return `Bucket ${src} is encrypted at rest and bucket ${dst} is not, so the copies are stored unencrypted`;
}

const isActive = (row: RuleContext['row']) => row !== null && (row.status === 'running' || row.status === 'cancelling' || row.status === 'queued');

/** The rule does something else; a new name or interval alone does not stop a run (jobs/live_rules.rs). */
const changed = (held: object, next: object) => canon({ ...held, name: '', interval: '' }) !== canon({ ...next, name: '', interval: '' });

/** The proxy keeps the rows of a rule that only got a new name: its name, interval and enabled flag are not part of what the rule is (jobs/live_rules.rs). */
const sameRule = (held: object, next: object) => canon({ ...held, name: '', interval: '', enabled: true }) === canon({ ...next, name: '', interval: '', enabled: true });

/** Why a rename is refused now; null: allowed. Server: config_apply.rs reconcile_job_rules, removed_rule_runs. */
export function renameBlock(held: Named | null, next: Named, row: RuleContext['row']): string | null {
  if (!held || held.name === next.name.trim() || !row) return null;
  if (isActive(row)) return 'Stop the run first: the proxy refuses a rename while the rule runs';
  if (row.paused && !sameRule(held, next)) return 'Save the new name alone, then the other changes: a rename together with another change drops the pause';
  return null;
}

const PAUSED = 'the rule is paused, so no scheduled run starts until you resume it';

const capital = (s: string) => s.charAt(0).toUpperCase() + s.slice(1);

function dueIn(ctx: RuleContext, check: string): string {
  // Both schedulers skip a paused rule.
  if (ctx.row?.paused) return PAUSED;
  const at = ctx.row?.next_due_at;
  if (at == null || at * 1000 <= ctx.now) return `it is due now, so it runs at the next check, within ${check}`;
  const mins = Math.max(1, Math.round((at * 1000 - ctx.now) / 60_000));
  return `its next run is in about ${mins < 120 ? `${mins} min` : `${Math.round(mins / 60)} h`}`;
}

/** When the saved replication rule first acts. Server: replication/scheduler.rs:47-98, job_store/rules.rs:109-120. */
function replicationWhen(held: ReplicationRuleConfig | null, next: ReplicationRuleConfig, ctx: RuleContext): string {
  if (!ctx.on) return 'Replication is off, so the rule does not run until you turn it on';
  if (!next.enabled) return 'The rule is off, so it runs only when you press Run Now';
  const fresh = held === null || (held.name !== next.name && !sameRule(held, next));
  return fresh ? `It runs at the next check, within ${ctx.tick}` : `Saving does not start a run: ${dueIn(ctx, ctx.tick)}`;
}

/** A bucket and prefix as one value; the separator cannot be in a bucket name. */
const spot = (s: { bucket: string; prefix: string }) => JSON.stringify([s.bucket, s.prefix]);
const renameLine = (held: Named, next: Named) =>
  !sameRule(held, next)
    ? `A new name together with another change makes it a new rule for the proxy: the run history of ${held.name} is removed`
    : 'The rule keeps its pause, its next run and its run history under the new name';
const STOPS_RUN = 'The run in progress stops at its next check, and the next run uses the changed rule';

/** What saving `next` over `held` (null: a new rule) does to objects. */
export function replicationEffect(held: ReplicationRuleConfig | null, next: ReplicationRuleConfig, ctx: RuleContext): Effect {
  const reaches = held === null || reach(held) !== reach(next) || (!held.enabled && next.enabled);
  const renamed = held !== null && held.name !== next.name;
  const newDest = held === null || spot(held.destination) !== spot(next.destination);
  const newSrc = held !== null && spot(held.source) !== spot(next.source);
  const lines: string[] = [];
  const gone = missingBucketsLine(ctx, [next.source.bucket]);
  if (gone) lines.push(gone);
  let destructive = false;
  if (reaches && next.replicate_deletes) {
    destructive = true;
    lines.push(replicationDoes(next)[2], 'How many objects it deletes is not known: the proxy has no dry run for replication. A deleted object cannot be restored');
  }
  // planner.rs:259-325: each policy decides when an object on the destination is replaced; a new source brings new objects to compare.
  if (newDest || newSrc || held.conflict !== next.conflict) {
    lines.push(CONFLICT_TEXT[next.conflict]);
    if (next.conflict !== 'skip-if-dest-exists') destructive = true;
  }
  const plain = held === null || held.destination.bucket !== next.destination.bucket || held.source.bucket !== next.source.bucket ? plaintextLine(next.source.bucket, next.destination.bucket, ctx.encrypts) : null;
  if (plain) {
    destructive = true;
    lines.push(plain);
  }
  if (held && newDest) lines.push(`The copies in ${place(held.destination.bucket, held.destination.prefix)} stay there: the proxy does not delete them`);
  if (renamed) lines.push(renameLine(held, next));
  if (held && changed(held, next) && isActive(ctx.row)) lines.push(STOPS_RUN);
  if (destructive || renamed) lines.push(replicationWhen(held, next, ctx));
  return { lines, destructive };
}

/** When the saved lifecycle rule first acts. Server: lifecycle/mod.rs:24-31, config_apply.rs:92-107, scheduler.rs:20-26. */
function lifecycleWhen(held: LifecycleRuleConfig | null, next: LifecycleRuleConfig, ctx: RuleContext): string {
  if (!ctx.on) return 'Lifecycle is off, so no rule runs until you turn it on';
  const fresh = held === null || (held.name !== next.name && !sameRule(held, next)) || ctx.row === null || (ctx.row.next_due_at == null && !ctx.row.paused);
  if (fresh) return `Its first run is about ${ctx.tick} after you save it, so you can preview it before`;
  if (changed(held, next) && isActive(ctx.row)) return STOPS_RUN;
  return `The change applies from the next run: ${dueIn(ctx, '30 seconds')}`;
}

export function lifecycleEffect(held: LifecycleRuleConfig | null, next: LifecycleRuleConfig, ctx: RuleContext): Effect {
  const lines: string[] = [];
  const gone = missingBucketsLine(ctx, [next.bucket, lcDest(next)]);
  if (gone) lines.push(gone);
  const renamed = held !== null && held.name !== next.name;
  if (renamed) lines.push(renameLine(held, next));
  // A rule that is off never runs, not even by Run Now (api/admin/lifecycle.rs:159-172).
  if (!next.enabled) return { lines, destructive: false };
  const reaches = held === null || !held.enabled || reach(held) !== reach(next);
  const writes = lcDest(next) !== null;
  if (!reaches || (!lcDeletes(next) && !writes)) {
    if (renamed) lines.push(lifecycleWhen(held, next, ctx));
    return { lines, destructive: false };
  }
  lines.unshift(lifecycleDoes(next));
  const plain = plaintextLine(next.bucket, lcDest(next), ctx.encrypts);
  if (plain) lines.push(plain);
  lines.push(`How many objects it ${lcDeletes(next) ? 'deletes' : 'copies'} is not known before the save: Preview counts them on the saved rule${lcDeletes(next) ? '. A deleted object cannot be restored' : ''}`, lifecycleWhen(held, next, ctx));
  return { lines, destructive: true };
}

/** Turning the switch of a kind on: what each enabled rule then does. Empty: nothing to ask. */
export function switchOnEffect(kind: RuleKind, rules: readonly (ReplicationRuleConfig | LifecycleRuleConfig)[], rows: ReadonlyMap<string, RuleContext['row']>, ctx: Omit<RuleContext, 'row' | 'on'>): string[] {
  const out: string[] = [];
  for (const r of rules) {
    if (!r.enabled) continue;
    const c = { ...ctx, on: true, row: rows.get(r.name) ?? null };
    if (kind === 'replication') {
      const rr = r as ReplicationRuleConfig;
      if (!rr.replicate_deletes && rr.conflict !== 'content-diff') continue;
      out.push(`${rr.name}: ${replicationDoes(rr).slice(1).join('. ')}. ${capital(c.row ? dueIn(c, ctx.tick) : `it runs within ${ctx.tick}`)}`);
    } else {
      const lr = r as LifecycleRuleConfig;
      const fresh = c.row === null || (c.row.next_due_at == null && !c.row.paused);
      out.push(`${lr.name}: ${lifecycleDoes(lr)}. ${fresh ? `Its first run is about ${ctx.tick} after this` : capital(dueIn(c, '30 seconds'))}`);
    }
  }
  return out;
}

// ── Rows ─────────────────────────────────────────────────────────

/** The tick the server uses: it clamps a short one and falls back on an invalid one (replication/scheduler.rs:235-242, lifecycle/scheduler.rs:312-319). */
export function effectiveTick(kind: RuleKind, raw: string): string {
  const secs = durationSeconds(raw.trim());
  const [fallback, limit] = kind === 'replication' ? (['30s', LIMITS.replicationTick] as const) : (['1h', LIMITS.lifecycleTick] as const);
  if (secs === null) return fallback;
  if (secs < limit.min) return limitText(limit.min);
  return secs > limit.max ? limitText(limit.max) : raw.trim();
}

type RowFacts = Pick<JobRow, 'status' | 'enabled' | 'paused' | 'pause_waived' | 'detail'>;

/** The state of a rule in words, from its jobs row: a run in progress first, then the switches. */
export function ruleState(row: RowFacts | undefined, on: boolean): { text: string; tone: 'ok' | 'warn' | 'bad' | 'neutral' } {
  if (!row) return { text: 'Not saved yet', tone: 'neutral' };
  // A pause stops a run at its next check (jobs/control.rs:30-45).
  if (row.status === 'running') return { text: row.paused ? (row.pause_waived ? 'Running once; the rule stays paused' : 'Pausing') : 'Running', tone: 'neutral' };
  if (row.status === 'cancelling') return { text: 'Stopping', tone: 'neutral' };
  if (row.status === 'queued') return { text: 'Waiting to start', tone: 'neutral' };
  if (row.enabled === false) return { text: row.paused ? 'Off and paused' : 'Off', tone: 'neutral' };
  if (row.paused) return { text: 'Paused', tone: 'warn' };
  if (!on) return { text: 'Not running: the switch is off', tone: 'warn' };
  const held = row.detail?.deferred;
  if (typeof held === 'string' && held) return { text: `Held: ${fieldSentence(held)}`, tone: 'warn' };
  return { text: 'On', tone: 'ok' };
}

/** The newest failed object of the rule's latest run (a throttled destination shows here while the run goes on), or null. */
export function failureText(row: Pick<JobRow, 'last_error'> | undefined): string | null {
  return row?.last_error ? `Latest failure: ${failureLine(row.last_error)}` : null;
}

/** The runs of the rule on other proxy instances, or null. */
export function peerRunsText(row: Pick<JobRow, 'peer_runs'> | undefined): string | null {
  const nodes = [...new Set((row?.peer_runs ?? []).map((p) => p.node))];
  return nodes.length > 0 ? `Runs on another proxy instance: ${nodes.join(', ')}` : null;
}

/** "Copies prod-artifacts/builds/ to backup-artifacts" — the row's subtitle. */
export function replicationSummary(r: ReplicationRuleConfig): string {
  const parts = [`${place(r.source.bucket, r.source.prefix)} to ${place(r.destination.bucket, r.destination.prefix)}`, `every ${r.interval}`];
  if (r.replicate_deletes) parts.push('deletes on the destination');
  return parts.join(' · ');
}

export function lifecycleSummary(r: LifecycleRuleConfig): string {
  const a = r.action;
  const scope = place(r.bucket, r.prefix);
  if (typeof a === 'object' && a.type === 'retain-newest') return `${scope} · keeps the newest ${n(a.count)}`;
  if (typeof a === 'object') return `${scope} · ${a.delete_source_after_success ? 'moves' : 'copies'} after ${r.expire_after ?? ''} to ${a.destination.bucket}`;
  return `${scope} · deletes after ${r.expire_after ?? ''}`;
}

/** Event-driven changes of this instance since it started (detail.events, in memory): they write no run. */
export function liveCopiesText(row: Pick<JobRow, 'kind' | 'detail'> | undefined): string | null {
  if (!row) return null;
  const s = liveCopySummary(row);
  return s && s.counts ? `Live changes on this instance since it started: ${s.counts}` : null;
}

// ── Run words ────────────────────────────────────────────────────

const ENDED: Record<string, string> = {
  completed: 'Completed',
  failed: 'Failed',
  cancelled: 'Stopped by Stop Run',
  paused: 'Stopped by Pause',
};
const DEFERRED: Record<RuleKind, string> = {
  // lifecycle/worker.rs:1085-1098.
  lifecycle: 'Stopped by the proxy: a job, an unhealthy backend or a full disk held a bucket. The rule runs again later',
  // replication/worker.rs:924-946, 1040; worker/driver.rs:510-527.
  replication: 'Stopped early: the pass reached its page limit, a job or an unhealthy backend held a bucket, the destination disk was full, or the encryption check refused a write. The rule goes on at its next run',
};
/** The words of a settled run status. */
export const endedWord = (status: string, kind: RuleKind) => (status === 'deferred' ? DEFERRED[kind] : (ENDED[status] ?? fieldSentence(status)));

/** The last-run line of a rule row; null: the state line says it (a run in progress, or no row). */
export function lastRunText(kind: RuleKind, row: Pick<JobRow, 'status' | 'last_run_at'> | undefined, now: number): string | null {
  if (!row || isActiveJobStatus(row.status)) return null;
  if (row.status === 'idle') return 'Never ran';
  const at = row.last_run_at ? relativeTime(row.last_run_at * 1000, { now }) : null;
  return `Last run${at ? ` ${at}` : ''}: ${endedWord(row.status, kind).split(':')[0]}`;
}

/** The next-run line; null when no run is due (the switch, the rule or a pause holds it). */
export function nextRunLine(row: Pick<JobRow, 'trigger' | 'enabled' | 'paused' | 'next_due_at' | 'status'> | undefined, on: boolean, now: number): string | null {
  const t = row ? nextRunText(row, now, on) : null;
  return t ? t.charAt(0).toUpperCase() + t.slice(1) : null;
}

// ── Actions on a saved rule ──────────────────────────────────────

/** Why Run Now is refused before it is sent; null: it may run. Server: lifecycle.rs:159-197, replication.rs:53-66. */
export function runBlock(kind: RuleKind, on: boolean, row: Pick<JobRow, 'enabled' | 'paused' | 'status'> | undefined): string | null {
  if (!row) return 'The rule is not saved yet';
  if (!on) return `${kind === 'replication' ? 'Replication' : 'Lifecycle'} is off`;
  if (isActiveJobStatus(row.status)) return 'A run is in progress';
  if (kind === 'lifecycle' && row.enabled === false) return 'The rule is off';
  if (kind === 'lifecycle' && row.paused) return 'The rule is paused';
  return null;
}

/** The one name of the action that starts a rule at once: a replication rule that is off or paused runs once and stays so (replication.rs:62-66). */
export const RUN_NOW = 'Run Now';

/** What Run Now of a replication rule asks. It always asks, as lifecycle does: the proxy has no dry run for replication, so the words are the only preview. */
export function replicationRunAsk(r: ReplicationRuleConfig, row: Pick<JobRow, 'enabled' | 'paused'> | undefined, encrypts: RuleContext['encrypts']): Effect {
  const does = replicationDoes(r);
  const lines = [...does];
  if (r.replicate_deletes) lines.push('How many objects it deletes is not known: the proxy has no dry run for replication. A deleted object cannot be restored');
  const plain = plaintextLine(r.source.bucket, r.destination.bucket, encrypts);
  if (plain) lines.push(plain);
  if (row?.enabled === false || row?.paused) lines.push(`It runs once. The rule stays ${row.paused ? 'paused' : 'off'}`);
  return { lines, destructive: r.replicate_deletes || r.conflict === 'content-diff' || plain !== null };
}

const plural = (v: number, one: string, many = `${one}s`) => `${n(v)} ${v === 1 ? one : many}`;

/** The counts of a lifecycle preview, as Run Now asks with them. Server: lifecycle/worker.rs:155-158, 274-293 (counts are totals; the list is capped). */
export function previewEffect(p: LifecyclePreview): Effect & { shown: number; total: number } {
  const deleted = p.objects_deleted ?? 0;
  const moved = p.objects_moved ?? 0;
  const copied = p.objects_copied ?? 0;
  const split = deleted + moved + copied > 0;
  const acts: string[] = [];
  if (deleted) acts.push(`deletes ${plural(deleted, 'object')}`);
  if (moved) acts.push(`moves ${plural(moved, 'object')} (copies them, then deletes the originals)`);
  if (copied) acts.push(`copies ${plural(copied, 'object')}`);
  if (!split && p.objects_affected > 0) acts.push(`acts on ${plural(p.objects_affected, 'object')}`);
  const lines: string[] = [];
  if (acts.length === 0) lines.push(`No object is due: of ${plural(p.objects_scanned, 'object')} in scope, the run changes none now`);
  else lines.push(`The run ${acts.join(', ')}, ${formatBytes(p.bytes_affected)} in all, of ${plural(p.objects_scanned, 'object')} in scope`);
  const others = lifecycleSkipParts(p);
  if (others.length > 0) lines.push(`Of the other objects, ${others.join(', ')}`);
  const when = p.computed_at ? relativeTime(p.computed_at) : null;
  lines.push(`Counted ${when ?? 'now'}. The run counts again when it starts, so objects that become due before then are also in it`);
  const destructive = deleted + moved > 0 || (!split && p.objects_affected > 0);
  if (destructive) lines.push('A deleted object cannot be restored');
  return { lines, destructive, shown: p.candidates.length, total: p.objects_affected };
}

/** The rule that a Replication or Lifecycle URL names: `?rule=<name>`, or an old `?job=<kind>:<name>` of this kind. Pure. */
export function ruleInQuery(search: string, kind: RuleKind): string | null {
  const q = new URLSearchParams(search.startsWith('?') ? search.slice(1) : search);
  const named = q.get('rule');
  if (named) return named;
  const old = q.get('job');
  const idx = old ? old.indexOf(':') : -1;
  if (!old || idx <= 0 || old.includes('#') || old.slice(0, idx) !== kind) return null;
  return old.slice(idx + 1) || null;
}

/** The filter text of a Replication or Lifecycle URL: `?q=`. Pure. */
export function ruleFilterOf(search: string): string {
  return new URLSearchParams(search.startsWith('?') ? search.slice(1) : search).get('q') ?? '';
}

/** The rules whose name, bucket or prefix holds `q`, in any case. Pure. */
export function visibleRules<R extends ReplicationRuleConfig | LifecycleRuleConfig>(rules: R[], q: string): R[] {
  return filterItems(rules, q.trim(), (r) =>
    'source' in r
      ? [r.name, r.source.bucket, r.source.prefix, r.destination.bucket, r.destination.prefix]
      : [r.name, r.bucket, r.prefix, typeof r.action === 'object' && r.action.type === 'transition' ? r.action.destination.bucket : null],
  );
}

/** The words of the notice for a URL that names a rule the proxy does not have. */
export function missingRuleText(kind: RuleKind, name: string): string {
  return `No ${kind} rule is named “${name}”. It was renamed or deleted, or the link is wrong`;
}

/** What Stop Run does (replication keeps its cursor, lifecycle drops it). Server: jobs.rs kill_run, replication/worker/driver.rs drive_walk. */
export function stopText(kind: RuleKind): string {
  return kind === 'replication'
    ? 'The run stops in about a second. A copy in transfer is cancelled, not finished. What it copied stays, and the next run goes on from where it stopped: objects it handled since its last saved position are checked again'
    : 'The run stops at the next object. What it did stays, and the next run starts again from the first object';
}

const PAUSE_REACH = 'With a coordination bucket the other proxy instances pause it too, within seconds; without one the pause acts on this instance only';

/** What Pause does. Server: control.rs:30-45, replication.rs:341-384, lifecycle.rs:73-123. */
export function pauseText(kind: RuleKind, running: boolean): string {
  const run = running ? 'The run in progress stops at its next check. ' : '';
  return kind === 'replication'
    ? `${run}The rule does not run on schedule and does not copy new writes until Resume. Run Now still runs it. ${PAUSE_REACH}`
    : `${run}The rule does not run until Resume, and Run Now is refused. ${PAUSE_REACH}`;
}

/**
 * What Resume of a replication rule asks; null: nothing to ask. `last`: the status of the last run. Resume makes the rule due
 * at once (rules.rs:204-213); a pause skipped the events (event_consumer.rs:529-541), so a full pass makes up the deletes.
 */
export function resumeAsk(r: ReplicationRuleConfig, ctx: Pick<RuleContext, 'on' | 'tick'> & { last: string }): Effect | null {
  if (!r.replicate_deletes || !r.enabled || !ctx.on) return null;
  const when = `It runs at the next check, within ${ctx.tick}`;
  // A clean end clears the cursor (worker.rs:924-946; a failed run keeps it only on a fatal error); after a pause stop the rule is due again at once (664-669).
  const full = ctx.last === 'completed' || ctx.last === 'idle';
  const start = full ? `${when}, a full pass` : ctx.last === 'paused' ? `${when}. It goes on from where the pause stopped it, then makes a full pass at once` : `${when}. It can go on from where the last run stopped`;
  const catches = full || ctx.last === 'paused' ? 'This includes the copies of objects deleted on the source during the pause' : 'The next full pass deletes the copies of objects deleted on the source during the pause';
  return {
    lines: [start, replicationDoes(r)[2], catches, 'How many objects it deletes is not known: the proxy has no dry run for replication. A deleted object cannot be restored'],
    destructive: true,
  };
}

/** What Delete Rule does. Server: jobs.rs:1102-1260 (refused while a run or a verify is live; history purged). */
export function deleteRuleText(kind: RuleKind): string {
  return kind === 'replication'
    ? 'The rule and its run history are removed. The copies on the destination stay. A rule with a run or a verify in progress is not removed: stop it first'
    : 'The rule and its run history are removed. No object changes. A rule with a run in progress is not removed: stop it first';
}

/** The form of Add Rule and Edit Rule of replication: a key the form does not show stays as `from` has it. */
export const REPLICATION_FORM: RowForm<ReplicationRuleConfig, ReplicationForm> = {
  formOf: (row) => replicationFormOf(row),
  rowOf: (form, from) => carryUnknown('replication', from, replicationRuleOf(form)),
};

/** The form of Add Rule and Edit Rule of lifecycle: a key the form does not show stays as `from` has it. */
export const LIFECYCLE_FORM: RowForm<LifecycleRuleConfig, LifecycleForm> = {
  formOf: (row) => lifecycleFormOf(row),
  rowOf: (form, from) => carryUnknown('lifecycle', from, lifecycleRuleOf(form)),
};
