// Pure logic of Settings › Event Delivery on the new interface: settings, destination forms, list edits, rows and the words of each change. No React, no I/O.
// Server facts (file:line) are in deliveryView.test.ts, which drives the text tests from them.
import { EMPTY_FORM, EVENT_KINDS, type EventDeliveryWire, type EventDestinationWire } from '../components/webhookDeliveryPayload';
import { durationError, durationSeconds, LIMITS, limitText, preciseSeconds, type DurationLimit } from '../components/jobs/humanDuration';
import { globError } from '../components/jobs/lifecycleText';
import type { SlackMode } from '../slackView';
import { needsAllowLocal } from './outboundAddress';
import { quantity } from '../utils';
import { fieldSentence } from './usersView';
import { nameList } from './backendsView';

/** What the section GET sends in place of a stored secret; sent back, the server puts the stored value in its place by destination name and field. */
export const SECRET_MASK = '__redacted__';

export type EventKind = (typeof EVENT_KINDS)[number];
export type Destination = EventDestinationWire;
export { EVENT_KINDS };

export const KIND_TEXT: Record<EventKind, string> = {
  ObjectCreated: 'Object created',
  ObjectDeleted: 'Object deleted',
  ObjectCopied: 'Object copied',
  ReplicationObjectCopied: 'Copied by replication',
  LifecycleTransitioned: 'Copied by lifecycle',
  LifecycleExpired: 'Deleted by lifecycle',
};

// ── Settings ─────────────────────────────────────────────────────

export interface DeliverySettings {
  enabled: boolean;
  allowLocal: boolean;
  destinations: Destination[];
  tick: string;
  batchSize: number;
  requestTimeout: string;
  maxAttempts: number;
  retryBase: string;
  retryMax: string;
  staleClaimAfter: string;
  deliveredRetention: string;
  deliveredMaxRows: number;
  pruneBatch: number;
}

/** The settings with the server defaults filled in (EventDeliveryConfig::default; the GET leaves out a default section). */
export function settingsOf(w: EventDeliveryWire | undefined): DeliverySettings {
  const d = EMPTY_FORM;
  const e = w ?? {};
  return {
    enabled: e.enabled ?? d.enabled,
    allowLocal: e.allow_local ?? d.allow_local,
    destinations: e.destinations ?? [],
    tick: e.tick_interval ?? d.tick_interval,
    batchSize: e.batch_size ?? d.batch_size,
    requestTimeout: e.request_timeout ?? d.request_timeout,
    maxAttempts: e.max_attempts ?? d.max_attempts,
    retryBase: e.retry_base ?? d.retry_base,
    retryMax: e.retry_max ?? d.retry_max,
    staleClaimAfter: e.stale_claim_after ?? d.stale_claim_after,
    deliveredRetention: e.delivered_retention ?? d.delivered_retention,
    deliveredMaxRows: e.delivered_max_rows ?? d.delivered_max_rows,
    pruneBatch: e.prune_batch ?? d.prune_batch,
  };
}

/** The duration the dispatcher uses: an invalid one falls back to the default, one outside the range to its nearest end (background.rs parse_duration_or). */
function effective(raw: string, fallback: string, limit: DurationLimit): string {
  const secs = preciseSeconds(raw.trim());
  if (secs === null) return fallback;
  if (secs < limit.min) return limitText(limit.min);
  return secs > limit.max ? limitText(limit.max) : raw.trim();
}
export const effectiveTick = (s: Pick<DeliverySettings, 'tick'>) => effective(s.tick, '10s', LIMITS.eventTick);

/** Does a destination name a place to post (EventDestination::target)? A delivery with none is inactive. */
export function hasTarget(d: Destination): boolean {
  const has = (v: string | undefined) => (v ?? '').trim() !== '';
  const [u, c, t] = [has(d.url), has(d.channel), has(d.bot_token)];
  if (d.type === 'webhook') return u && !c && !t;
  if (Object.keys(d.headers ?? {}).length > 0) return false;
  return (u && !c && !t) || (!u && c && t);
}

/** The names of the destination fields in the merge lines and the ticks of a dialog. */
export const MERGE_LABELS = { url: 'URL', bot_token: 'Bot token', icon_emoji: 'Icon emoji', select: 'Object filter', enabled: 'On or off' };

export const isOn = (d: Destination) => d.enabled !== false;
/** A destination that gets events: on, with a receiver. */
export const isLive = (d: Destination) => isOn(d) && hasTarget(d);

export const isActive = (s: Pick<DeliverySettings, 'enabled' | 'destinations'>) => s.enabled && s.destinations.some(isLive);

/** The subtitle of Allow Local Receivers: the destinations that block a turn-off are named up to three, then counted. */
export function localReceiversSubtitle(allowLocal: boolean, needLocal: string[]): string {
  if (!allowLocal) return 'Only https:// URLs on public addresses';
  if (needLocal.length === 0) return 'URLs on http:// and on private and loopback addresses are allowed. Cloud-metadata and link-local addresses stay refused';
  const one = needLocal.length === 1;
  return `${nameList(needLocal)} ${one ? 'posts' : 'post'} to http:// or a local address: change or remove ${one ? 'it' : 'them'} before you turn this off`;
}

/** The subtitle of Send Events: what the dispatcher does now (config_sections.rs is_active). */
export function sendSubtitle(s: Pick<DeliverySettings, 'enabled' | 'destinations'>): string {
  const live = s.destinations.some(isLive);
  const allOff = !live && s.destinations.some(hasTarget);
  if (s.enabled && allOff) return 'No destination with a receiver is on, so no event is sent';
  if (s.enabled) return live ? 'Events go to the destinations that select them' : 'No destination has a receiver, so no event is sent';
  if (live) return 'No event is sent';
  if (allOff) return 'No destination with a receiver is on: turn one on first';
  return s.destinations.length > 0 ? 'No destination has a receiver: give one a URL or a Slack connection first' : 'Add a destination first';
}

/** What the destination list says of delivery, in the server's terms (event_delivery.rs deliver_*, settle). */
export const DESTINATIONS_CAPTION =
  'A webhook gets a POST of the deltaglider.event.v2 JSON of each event; Slack gets a message. An event counts as delivered when every destination that selects it took it: a webhook or a Slack Incoming Webhook answered with a 2xx status, and a Slack bot token post got "ok": true. A redirect counts as a failure.\n\nA failed post gets another try later, until Attempts are used up. An error that no retry can fix, such as a URL that the address rule refuses or an invalid header, fails the event at once. A name that resolves to a refused address fails when the post connects, and gets its other tries.\n\nA crash can post an event twice, so receivers should ignore a repeated event id. Requests carry no signature: to let a receiver check them, add a header such as Authorization';

/** The Attempts caption (event_delivery.rs prune_outbox: the failed prune counts from failed_at, above no listener cursor, in prune_batch rounds). */
export const ATTEMPTS_CAPTION =
  'Tries before an event fails. While delivery is on, a failed event leaves the Event Log 24h after it failed, or after Keep Delivered Events For when that is longer. It stays while Prune Batch is 0, and while event-driven replication did not read it yet. Requeue in the Event Log gives it all its attempts again';

const ENV_REF = /^\$\{env:([A-Za-z_][A-Za-z0-9_]*)(?::-[^}]*)?\}$/;
/** The variable name of a `${env:NAME}` value, or null. The GET does not mask such a value (config/mod.rs redact). */
const envRefName = (v: string | undefined) => ENV_REF.exec((v ?? '').trim())?.[1] ?? null;

// ── Rows ─────────────────────────────────────────────────────────

/** A URL for a list: scheme, host and port; a path or query can hold a token, so it shows as "/…". Credentials in the URL never show. */
export function maskedUrl(raw: string | undefined): string {
  const text = (raw ?? '').trim();
  if (text === SECRET_MASK) return 'Stored URL';
  const env = envRefName(text);
  if (env) return `URL from environment variable ${env}`;
  try {
    const u = new URL(text);
    const rest = u.pathname.replace(/^\/+|\/+$/g, '') !== '' || u.search !== '' || u.hash !== '';
    return `${u.protocol}//${u.host}${rest ? '/…' : ''}`;
  } catch {
    return 'Not a valid URL';
  }
}

type SlackConnect = SlackMode;
const slackConnectOf = (d: Destination): SlackConnect => (d.type === 'slack' && !(d.url ?? '').trim() && ((d.channel ?? '').trim() || (d.bot_token ?? '').trim()) ? 'bot' : 'webhook');

/** Where a destination posts, in words a list may show. */
function receiverText(d: Destination): string {
  if (d.type === 'webhook') return d.url === SECRET_MASK ? 'Webhook with a stored URL' : `Webhook ${maskedUrl(d.url)}`;
  return slackConnectOf(d) === 'bot' ? `Slack channel ${(d.channel ?? '').trim()}` : 'Slack Incoming Webhook';
}

function kindsText(events: readonly string[] | undefined): string {
  const list = EVENT_KINDS.filter((k) => (events ?? []).includes(k));
  return list.length === 0 ? 'Every kind of event' : list.map((k) => KIND_TEXT[k]).join(', ');
}

/** The kinds in the middle of a sentence: "every kind", "kind object created", "kinds object created, object deleted". */
function kindsClause(events: readonly string[] | undefined): string {
  const list = EVENT_KINDS.filter((k) => (events ?? []).includes(k));
  return list.length === 0 ? 'every kind' : `${list.length === 1 ? 'kind' : 'kinds'} ${list.map((k) => KIND_TEXT[k].toLowerCase()).join(', ')}`;
}

/** The first letter in lowercase: a bucket or prefix further in the text keeps its case. */
const lowerFirst = (t: string) => t.charAt(0).toLowerCase() + t.slice(1);

function objectsText(sel: Destination['select']): string {
  const s = sel ?? {};
  const bucket = (s.bucket ?? '').trim();
  const prefix = s.prefix ?? '';
  const where = bucket ? `Objects in ${prefix ? `${bucket}/${prefix}` : bucket}` : prefix ? `Objects under ${prefix} in every bucket` : 'Every object';
  return (s.include?.length ?? 0) + (s.exclude?.length ?? 0) > 0 ? `${where} that its filters select` : where;
}

/** The lines of a destination row. */
export function destinationLines(d: Destination): string[] {
  const headers = Object.keys(d.headers ?? {});
  return [
    receiverText(d),
    `${kindsText(d.events)} · ${objectsText(d.select)}`,
    ...(d.type === 'webhook' && headers.length > 0 ? [`Headers ${headers.join(', ')} (values hidden)`] : []),
  ];
}

export function tuningSummary(s: DeliverySettings): string {
  return `${quantity(s.maxAttempts, 'attempt')}, ${s.retryBase} to ${s.retryMax} between them, ${s.requestTimeout} timeout, a check every ${s.tick}`;
}

const MAX_ERROR_SHOWN = 300;
/** A server error for the page: plain text, cut to a length a row can hold. */
export function shortError(text: string): string {
  const t = text.trim();
  return t.length > MAX_ERROR_SHOWN ? `${t.slice(0, MAX_ERROR_SHOWN)}…` : t;
}

// ── Destination form ─────────────────────────────────────────────

export interface HeaderForm {
  id: string;
  name: string;
  /** Empty for a stored header: the server keeps its value. */
  value: string;
  /** The name came from the server with a stored value; it cannot be renamed (remove it and add a new one). */
  stored: boolean;
}

export interface DestinationForm {
  name: string;
  /** The dialog keeps it; the destination menu changes it. */
  enabled: boolean;
  type: 'webhook' | 'slack';
  /** Empty while `urlStored` keeps the stored one. */
  url: string;
  urlStored: boolean;
  headers: HeaderForm[];
  slackConnect: SlackConnect;
  /** Empty while `slackUrlStored` keeps the stored one. */
  slackUrl: string;
  slackUrlStored: boolean;
  channel: string;
  /** Empty while `botTokenStored` keeps the stored one. */
  botToken: string;
  botTokenStored: boolean;
  username: string;
  iconEmoji: string;
  /** Empty = every kind. */
  events: EventKind[];
  bucket: string;
  prefix: string;
  include: string;
  exclude: string;
}

const stored = (v: string | undefined) => v === SECRET_MASK;

/** The name that a new destination of `type` starts with: the type, or the type with the first free number. */
const defaultDestinationName = (type: DestinationForm['type'], taken: readonly string[]) => {
  let name: string = type;
  for (let n = 2; taken.includes(name); n++) name = `${type}-${n}`;
  return name;
};

/** The form of a new destination after its type changed: a name that is still the default of the old type becomes the default of the new one. */
export function destinationFormOfType(f: DestinationForm, type: DestinationForm['type'], taken: readonly string[]): DestinationForm {
  const untouched = f.name === defaultDestinationName(f.type, taken);
  return { ...f, type, name: untouched ? defaultDestinationName(type, taken) : f.name };
}

/** The form of a stored destination (null: a new one, named `<type>`, `<type>-2`, …). A stored secret never enters the form. */
export function destinationFormOf(d: Destination | null, taken: readonly string[] = []): DestinationForm {
  const name = d?.name ?? defaultDestinationName('webhook', taken);
  const slack = d?.type === 'slack';
  const sel = d?.select ?? {};
  return {
    name,
    enabled: d === null || isOn(d),
    type: slack ? 'slack' : 'webhook',
    url: !slack && !stored(d?.url) ? (d?.url ?? '') : '',
    urlStored: !slack && stored(d?.url),
    headers: Object.entries(d?.headers ?? {}).map(([h, v], i) => ({ id: `h${i}`, name: h, value: stored(v) ? '' : v, stored: stored(v) })),
    slackConnect: d ? slackConnectOf(d) : 'webhook',
    slackUrl: slack && !stored(d?.url) ? (d?.url ?? '') : '',
    slackUrlStored: slack && stored(d?.url),
    channel: d?.channel ?? '',
    botToken: stored(d?.bot_token) ? '' : (d?.bot_token ?? ''),
    botTokenStored: stored(d?.bot_token),
    username: d?.username ?? '',
    iconEmoji: d?.icon_emoji ?? '',
    events: EVENT_KINDS.filter((k) => (d?.events ?? []).includes(k)),
    bucket: sel.bucket ?? '',
    prefix: sel.prefix ?? '',
    include: (sel.include ?? []).join('\n'),
    exclude: (sel.exclude ?? []).join('\n'),
  };
}

/** A new row with no name and no value: the admin added it and has not typed in it, so it is no header. */
const emptyRow = (h: HeaderForm) => !h.stored && h.name.trim() === '' && h.value.trim() === '';

/** A field of a stored secret that holds no text keeps the stored value (spaces are no text). */
const keeps = (isStored: boolean, value: string) => isStored && value.trim() === '';

const lines = (text: string) => text.split('\n').map((l) => l.trim()).filter((l) => l !== '');

/** The destination the form saves. A stored secret that the form leaves empty goes back as the mask, so the server keeps it. */
export function destinationOf(f: DestinationForm): Destination {
  const out: Destination = { name: f.name.trim(), type: f.type };
  if (!f.enabled) out.enabled = false;
  const opt = (v: string) => v.trim() || undefined;
  if (f.type === 'webhook') {
    out.url = keeps(f.urlStored, f.url) ? SECRET_MASK : f.url.trim();
    const rows = f.headers.filter((h) => !emptyRow(h));
    if (rows.length > 0) out.headers = Object.fromEntries(rows.map((h) => [h.name.trim(), keeps(h.stored, h.value) ? SECRET_MASK : h.value]));
  } else if (f.slackConnect === 'webhook') {
    out.url = keeps(f.slackUrlStored, f.slackUrl) ? SECRET_MASK : f.slackUrl.trim();
    if (opt(f.username)) out.username = opt(f.username);
    if (opt(f.iconEmoji)) out.icon_emoji = opt(f.iconEmoji);
  } else {
    out.channel = f.channel.trim();
    out.bot_token = keeps(f.botTokenStored, f.botToken) ? SECRET_MASK : f.botToken.trim();
  }
  if (f.events.length > 0) out.events = EVENT_KINDS.filter((k) => f.events.includes(k));
  const select: NonNullable<Destination['select']> = {};
  if (opt(f.bucket)) select.bucket = opt(f.bucket);
  if (f.prefix) select.prefix = f.prefix;
  if (lines(f.include).length > 0) select.include = lines(f.include);
  if (lines(f.exclude).length > 0) select.exclude = lines(f.exclude);
  if (Object.keys(select).length > 0) out.select = select;
  return out;
}

export type DestinationField = 'name' | 'url' | 'headers' | 'slackUrl' | 'channel' | 'botToken' | 'include' | 'exclude';

const NAME_RE = /^[A-Za-z0-9_.-]{1,64}$/;
const URL_RE = /^https?:\/\/[^\s/$.?#].[^\s]*$/i;
const HEADER_NAME_RE = /^[!#$%&'*+\-.^_`|~0-9A-Za-z]+$/;

/** The stored secrets that the save still sends as the mask (the server finds them by the destination name). */
export function keptSecrets(f: DestinationForm): string[] {
  if (f.type === 'webhook') return [...(keeps(f.urlStored, f.url) ? ['the URL'] : []), ...f.headers.filter((h) => keeps(h.stored, h.value)).map((h) => `the value of header ${h.name}`)];
  if (f.slackConnect === 'webhook') return keeps(f.slackUrlStored, f.slackUrl) ? ['the Incoming Webhook URL'] : [];
  return keeps(f.botTokenStored, f.botToken) ? ['the bot token'] : [];
}

/** The field errors (the server's checks: config_sections.rs destination_errors, and the URL policy of allow_local). */
export function destinationErrors(f: DestinationForm, held: Destination | null, others: readonly string[], allowLocal: boolean): Partial<Record<DestinationField, string>> {
  const out: Partial<Record<DestinationField, string>> = {};
  const name = f.name.trim();
  if (!NAME_RE.test(name)) out.name = 'Use 1 to 64 letters, digits, ".", "_" or "-"';
  else if (others.includes(name)) out.name = 'Another destination has this name';
  else if (held && name !== held.name && keptSecrets(f).length > 0) {
    out.name = `The proxy keeps stored secrets by destination name. To rename it, type ${keptSecrets(f).join(', ')} again`;
  }
  // A ${env:NAME} value goes as written: the server resolves it, or refuses a name off its allowlist.
  const keptEnv = (value: string) => envRefName(value) !== null;
  if (f.type === 'webhook') {
    const url = f.url.trim();
    if (keeps(f.urlStored, f.url)) {
      /* kept */
    } else if (!url) out.url = 'Enter the URL that receives the events';
    else if (keptEnv(url)) {
      /* kept */
    } else if (!URL_RE.test(url)) out.url = 'Enter an http:// or https:// URL';
    else if (!allowLocal && needsAllowLocal(url)) out.url = 'Use a public https:// address, or turn on Allow Local Receivers';
    const rows = headerErrors(f.headers);
    const said = f.headers.flatMap((h, i) => (rows[h.id] ? [`Header ${i + 1}: ${rows[h.id]}`] : []));
    if (said.length > 0) out.headers = said.join('. ');
    // The server restores a stored header only for the same URL (api/admin/config/mod.rs receiver_change).
    const kept = f.headers.filter((h) => keeps(h.stored, h.value)).map((h) => h.name);
    if (!out.headers && held && !keeps(f.urlStored, f.url) && url !== (held.url ?? '').trim() && kept.length > 0) {
      out.headers = `The URL changed, so the stored value of ${kept.join(', ')} does not go to it: type the value again, or remove the header`;
    }
  } else if (f.slackConnect === 'webhook') {
    if (!keeps(f.slackUrlStored, f.slackUrl) && !keptEnv(f.slackUrl)) {
      if (!f.slackUrl.trim()) out.slackUrl = 'Enter the Incoming Webhook URL';
      else if (!URL_RE.test(f.slackUrl.trim())) out.slackUrl = 'Enter the https:// URL that Slack made';
      else if (!allowLocal && needsAllowLocal(f.slackUrl)) out.slackUrl = 'Use a public https:// address, or turn on Allow Local Receivers';
    }
  } else {
    if (!f.channel.trim()) out.channel = 'Enter a channel, such as #deploys or C0123ABC';
    if (!f.botTokenStored && !f.botToken.trim()) out.botToken = 'Enter the bot token';
  }
  const bad = (text: string) => lines(text).map((g) => globError(g)).find(Boolean);
  const inc = bad(f.include);
  const exc = bad(f.exclude);
  if (inc) out.include = fieldSentence(inc);
  if (exc) out.exclude = fieldSentence(exc);
  return out;
}

// ── List edits ───────────────────────────────────────────────────

const same = (a: unknown, b: unknown) => JSON.stringify(a) === JSON.stringify(b);

/**
 * The list after a dialog saved `next` over `held` (null: a new destination, added last). Null when the edit no
 * longer applies: the held destination changed or is gone, or a new name is taken now. So a stale dialog never
 * writes over another admin's change.
 */
export function withDestination(cur: readonly Destination[], held: Destination | null, next: Destination): Destination[] | null {
  if (held === null) return cur.some((d) => d.name === next.name) ? null : [...cur, next];
  const i = cur.findIndex((d) => d.name === held.name);
  if (i < 0 || !same(cur[i], held)) return null;
  if (next.name !== held.name && cur.some((d) => d.name === next.name)) return null;
  return cur.map((d, j) => (j === i ? next : d));
}

/** The list without `held`; null when it changed or is gone. */
export function withoutDestination(cur: readonly Destination[], held: Destination): Destination[] | null {
  const i = cur.findIndex((d) => d.name === held.name);
  if (i < 0 || !same(cur[i], held)) return null;
  return cur.filter((_, j) => j !== i);
}

/** The error of each header row, by row id, lower case to follow "Header N: "; a repeated name marks the later row. */
export function headerErrors(headers: readonly HeaderForm[]): Record<string, string> {
  const out: Record<string, string> = {};
  const seen = new Set<string>();
  for (const h of headers) {
    const name = h.name.trim();
    if (emptyRow(h)) continue;
    if (name === '') out[h.id] = 'enter a header name';
    else if (!HEADER_NAME_RE.test(name)) out[h.id] = `name "${name}" is not valid: use letters, digits and - only`;
    else if (!h.stored && h.value.trim() === '') out[h.id] = 'enter a value';
    else if (/[\r\n]/.test(h.value)) out[h.id] = 'the value has a line break';
    else if (seen.has(name.toLowerCase())) out[h.id] = 'another header has this name';
    seen.add(name.toLowerCase());
  }
  return out;
}

/** Why `withDestination` or `withoutDestination` gave null against the list now: a name taken in the meantime, or a changed or gone destination. */
export function whyNotApplied(cur: readonly Destination[], held: Destination | null, next: Destination): string {
  if (cur.some((d) => d.name === next.name && d.name !== held?.name)) {
    return `A destination named ${next.name} exists now, so nothing was saved: another admin added it, or an earlier save of yours went through. Look at the list, then choose another name if needed`;
  }
  return 'The destination changed or was removed in the meantime, so nothing was saved';
}

// ── What a change does ───────────────────────────────────────────

export interface Effect {
  lines: string[];
  /** It sends data to a new place or can lose events: a warning before the save. */
  warn: boolean;
  /** It loses events: the verb is red. */
  destructive: boolean;
}

/** What the page knows of event-driven replication, the other reader of the event log; null when it is not known. */
export interface ReplicationFacts {
  /** `storage.replication.enabled`. */
  enabled: boolean;
  /** An enabled rule exists. */
  ruleOn: boolean;
}

export interface DeliveryContext {
  settings: DeliverySettings;
  /** Events that wait for their first try or a retry (the event log counts), or null. */
  pending: number | null;
  replication: ReplicationFacts | null;
}

const PAYLOAD = 'Each event names its id, kind, bucket and key; the event of an upload adds its size, storage type and ETag. It holds no delivery state, such as attempts or errors';
const n = (v: number) => v.toLocaleString('en-US');

/** What turning delivery off does to the events in the log and to new events. */
function offLines(ctx: Pick<DeliveryContext, 'settings' | 'replication'>): string[] {
  const tick = effectiveTick(ctx.settings);
  const r = ctx.replication;
  const out = ['No event is sent while delivery is off'];
  const hour = 'an hour after event-driven replication last read the event log';
  if (r === null) {
    out.push(`Events that were never tried are deleted when no replication rule reads them, from the next check on, and events of new writes are kept only while a replication rule reads them, or until ${hour}. Delivery does not send deleted events when it is on again`);
  } else if (!r.enabled) {
    out.push(`Events that were never tried are deleted from the next check on (one every ${tick}), except those that event-driven replication did not read yet in the last hour. Events of new writes are not kept, except for ${hour}. Delivery does not send them when it is on again`);
  } else if (r.ruleOn) {
    out.push('Events that were never tried are deleted after event-driven replication reads them, and so are the events of new writes. Delivery does not send them when it is on again');
  } else {
    out.push(`Events of new writes are kept only until ${hour}, so delivery never sends the later ones. Events that wait now are kept, except those that event-driven replication read in the last hour`);
  }
  out.push('Events that delivery tried before stay: a retrying event gets its next try when delivery is on, and a failed event stays in the Event Log while delivery is off');
  return out;
}

export function offEffect(ctx: Pick<DeliveryContext, 'settings' | 'replication'>): Effect {
  return { lines: offLines(ctx), warn: true, destructive: !(ctx.replication?.enabled === true && !ctx.replication.ruleOn) };
}

const listNames = (ds: readonly Destination[]) => ds.map((d) => d.name).join(', ');

/** Turning delivery on sends the events that wait and every new event. */
export function onEffect(ctx: DeliveryContext): Effect {
  const live = ctx.settings.destinations.filter(isLive);
  const waiting = ctx.pending === null ? 'the events that wait in the event log, and ' : ctx.pending === 0 ? '' : `the ${n(ctx.pending)} ${ctx.pending === 1 ? 'event' : 'events'} that wait in the event log, and `;
  return {
    lines: [`Delivery sends ${waiting}each new event to the destinations that select it: ${listNames(live)}`, PAYLOAD],
    warn: true,
    destructive: false,
  };
}

export function allowLocalOnEffect(): Effect {
  return {
    lines: [
      'The proxy then also sends events to http:// URLs, to private and loopback addresses, and to localhost and names that end in .internal, .local or .localdomain, such as a service on this host or on your network',
      'A wrong URL can then reach an internal service. Cloud-metadata and link-local addresses stay refused',
    ],
    warn: true,
    destructive: false,
  };
}

const kindsOf = (d: Destination) => (d.events && d.events.length > 0 ? EVENT_KINDS.filter((k) => d.events?.includes(k)) : [...EVENT_KINDS]);
const sel = (d: Destination) => ({ bucket: (d.select?.bucket ?? '').trim(), prefix: d.select?.prefix ?? '', include: d.select?.include ?? [], exclude: d.select?.exclude ?? [] });

/** True when `next` selects no event that `held` did not: every part of the selection is the same or narrower. */
export function selectsNoMore(held: Destination, next: Destination): boolean {
  const a = sel(held);
  const b = sel(next);
  const kinds = kindsOf(next).every((k) => kindsOf(held).includes(k));
  const bucket = a.bucket === '' || a.bucket === b.bucket;
  const prefix = b.prefix.startsWith(a.prefix);
  const include = a.include.length === 0 || (b.include.length > 0 && b.include.every((g) => a.include.includes(g)));
  const exclude = a.exclude.every((g) => b.exclude.includes(g));
  return kinds && bucket && prefix && include && exclude;
}

/** What the post goes to: the same text for the same receiver (event_delivery.rs receiver()); null when not known, such as a stored URL. */
function receiverKey(d: Destination): string | null {
  if (d.type === 'webhook') return d.url && d.url !== SECRET_MASK ? `webhook ${d.url.trim()}` : null;
  if (slackConnectOf(d) === 'bot') return `channel ${(d.channel ?? '').trim()}`;
  return null;
}

const OFF = 'Delivery is off, so nothing is sent until it is on';

/** The effect of saving `next` over `held` (null: a new destination). */
export function destinationEffect(held: Destination | null, next: Destination, ctx: DeliveryContext): Effect {
  const out: string[] = [];
  let warn = false;
  const others = ctx.settings.destinations.filter((d) => d.name !== (held?.name ?? next.name));
  const twin = receiverKey(next) && others.find((d) => isOn(d) && receiverKey(d) === receiverKey(next));
  if (held === null) {
    out.push(`Events that wait in the event log now and new events of ${kindsClause(next.events)} for ${lowerFirst(objectsText(next.select))} go to ${receiverText(next)}`, PAYLOAD);
    warn = true;
  } else {
    const moved = receiverText(held) !== receiverText(next) || (next.type === 'webhook' && (held.url ?? '').trim() !== (next.url ?? '').trim()) || (next.type === 'slack' && next.url !== undefined && next.url !== SECRET_MASK);
    if (moved) {
      out.push(`Events of this destination go to ${receiverText(next)} from now, also the events that wait for a retry`, PAYLOAD);
      warn = true;
    }
    if (next.name !== held.name) {
      out.push(`The proxy keeps the delivery state by name, so ${next.name} counts as a new receiver: an event that waits for a retry goes to it, also when ${held.name} took it`);
      warn = true;
    }
    const selection = !same(kindsOf(held), kindsOf(next)) || !same(sel(held), sel(next));
    if (selection) {
      out.push(`From now it gets events of ${kindsClause(next.events)} for ${lowerFirst(objectsText(next.select))}`);
      if (!selectsNoMore(held, next)) {
        out.push('This can send events of more objects or kinds than before');
        warn = true;
      }
    }
  }
  if (twin) out.push(`${twin.name} posts to the same receiver: an event that both select is posted once`);
  if (out.length > 0 && !isOn(next)) out.push('This destination is off, so nothing is sent to it until it is on');
  if (out.length > 0 && !ctx.settings.enabled) out.push(OFF);
  return { lines: out, warn, destructive: false };
}

/** `held` gets no event any more: its waiting events are not sent to it; the last one stops delivery. */
function goneEffect(held: Destination, ctx: DeliveryContext, first: string): Effect {
  const others = ctx.settings.destinations.some((d) => d.name !== held.name && isLive(d));
  const out = [first, ...(others ? ['An event that no other destination selects counts as delivered at its next try'] : [])];
  if (ctx.settings.enabled && !others && isLive(held)) {
    out.push('It is the last destination that is on, so delivery stops');
    return { lines: [...out, ...offLines(ctx).slice(1)], warn: true, destructive: true };
  }
  return { lines: out, warn: true, destructive: true };
}

export function deleteEffect(held: Destination, ctx: DeliveryContext): Effect {
  return goneEffect(held, ctx, `No event goes to ${held.name} after this. Events that wait for it now are not sent to it`);
}

/** The effect of turning `held` on or off. */
export function toggleEffect(held: Destination, on: boolean, ctx: DeliveryContext): Effect {
  if (!on) {
    return goneEffect(held, ctx, `No event goes to ${held.name} while it is off, and none is kept for it. Events that wait for it now are not sent to it`);
  }
  const lines = [`Events that wait in the event log now and new events of ${kindsClause(held.events)} for ${lowerFirst(objectsText(held.select))} go to ${receiverText(held)}`, PAYLOAD];
  return { lines: ctx.settings.enabled ? lines : [...lines, OFF], warn: true, destructive: false };
}

/** The list with `held` on or off; null when it changed or is gone. */
export function withToggled(cur: readonly Destination[], held: Destination, on: boolean): Destination[] | null {
  const { enabled: _, ...rest } = held;
  return withDestination(cur, held, on ? rest : { ...rest, enabled: false });
}

// ── Tuning ───────────────────────────────────────────────────────

export interface TuningForm {
  tick: string;
  batchSize: string;
  requestTimeout: string;
  maxAttempts: string;
  retryBase: string;
  retryMax: string;
  staleClaimAfter: string;
  deliveredRetention: string;
  deliveredMaxRows: string;
  pruneBatch: string;
}
export type TuningField = keyof TuningForm;

export function tuningFormOf(s: DeliverySettings): TuningForm {
  return {
    tick: s.tick,
    batchSize: String(s.batchSize),
    requestTimeout: s.requestTimeout,
    maxAttempts: String(s.maxAttempts),
    retryBase: s.retryBase,
    retryMax: s.retryMax,
    staleClaimAfter: s.staleClaimAfter,
    deliveredRetention: s.deliveredRetention,
    deliveredMaxRows: String(s.deliveredMaxRows),
    pruneBatch: String(s.pruneBatch),
  };
}

const DURATIONS: Array<[TuningField, DurationLimit]> = [['tick', LIMITS.eventTick], ['requestTimeout', LIMITS.eventRequestTimeout], ['retryBase', LIMITS.eventRetry], ['retryMax', LIMITS.eventRetry], ['staleClaimAfter', LIMITS.eventStaleClaim], ['deliveredRetention', LIMITS.eventRetention]];
const INTEGERS: Array<[TuningField, number, number]> = [['batchSize', 1, 500], ['maxAttempts', 1, 1_000_000], ['deliveredMaxRows', 0, 4_294_967_295], ['pruneBatch', 0, 4_294_967_295]];

/** Prune rounds per check (event_delivery.rs PRUNE_MAX_ROUNDS). */
const PRUNE_ROUNDS = 50;

export function tuningErrors(f: TuningForm): Partial<Record<TuningField, string>> {
  const out: Partial<Record<TuningField, string>> = {};
  for (const [k, limit] of DURATIONS) {
    const problem = durationError(f[k], { limit });
    if (problem) out[k] = problem;
  }
  for (const [k, min, max] of INTEGERS) {
    const t = f[k].trim();
    if (!/^\d+$/.test(t) || Number(t) < min || Number(t) > max) out[k] = `Enter a whole number from ${n(min)} to ${n(max)}`;
  }
  return out;
}

/** The fields the dialog changed, as the section patch sends them. */
export function tuningPatch(f: TuningForm, s: DeliverySettings): EventDeliveryWire {
  const held = tuningFormOf(s);
  const keys: Record<TuningField, keyof EventDeliveryWire> = {
    tick: 'tick_interval',
    batchSize: 'batch_size',
    requestTimeout: 'request_timeout',
    maxAttempts: 'max_attempts',
    retryBase: 'retry_base',
    retryMax: 'retry_max',
    staleClaimAfter: 'stale_claim_after',
    deliveredRetention: 'delivered_retention',
    deliveredMaxRows: 'delivered_max_rows',
    pruneBatch: 'prune_batch',
  };
  const out: Record<string, string | number> = {};
  for (const k of Object.keys(keys) as TuningField[]) {
    if (f[k].trim() === held[k].trim()) continue;
    out[keys[k]] = INTEGERS.some(([i]) => i === k) ? Number(f[k].trim()) : f[k].trim();
  }
  return out as EventDeliveryWire;
}

/** What a tuning change does that a caption cannot say. */
export function tuningEffect(f: TuningForm, s: DeliverySettings): Effect {
  const out: string[] = [];
  const attempts = Number(f.maxAttempts.trim());
  if (Number.isFinite(attempts) && attempts < s.maxAttempts) out.push(`An event that failed ${attempts} or more times fails for good at its next failure`);
  const keep = durationSeconds(f.deliveredRetention.trim());
  const old = durationSeconds(s.deliveredRetention.trim());
  if (keep !== null && keep > 0 && (old === null || old === 0 || keep < old)) out.push(`Delivered events older than ${f.deliveredRetention.trim()} leave the Event Log at the next check`);
  const rows = Number(f.deliveredMaxRows.trim());
  const prune = Number(f.pruneBatch.trim());
  if (Number.isFinite(rows) && rows < s.deliveredMaxRows && Number.isFinite(prune)) {
    out.push(prune === 0 ? 'Prune Batch is 0, so this limit does not apply' : `Delivered events over ${n(rows)} leave the Event Log while delivery is on, at most ${n(PRUNE_ROUNDS * prune)} per check`);
  }
  return { lines: out, warn: false, destructive: false };
}
