/**
 * Pure form state, validation and payload of the Event delivery page
 * (`advanced.event_delivery`). No React / antd imports.
 *
 * Each receiver is one entry of `destinations`. The section PUT is an RFC 7396
 * merge patch, which replaces an array whole, so the payload always carries the
 * full list: a removed destination or header is simply absent.
 *
 * Secrets (every URL, a bot token, every webhook header value) come back from
 * the server as the sentinel. A field that still holds it is sent as the
 * sentinel, and the server puts the saved value back by destination NAME and
 * field, only while the type and the URL stay the same. So a rename, a
 * header rename, a type change or a new URL leaves a masked secret with no saved value to follow it: the form asks for
 * the value again.
 */
import { formatMergeValue, type MergeSpec, type Rec } from '../draftMerge';
import { DELIVERY_LABELS, DESTINATION_LABELS, PAGE_TITLES, SLACK_URL_LABEL, labelsOf } from '../fieldLabels';
import type { SlackMode } from '../slackView';
import { durationError, LIMITS, type DurationLimit } from './jobs/humanDuration';

const REDACTED_SENTINEL = '__redacted__';

/** The event kinds of `src/event_outbox.rs::EventKind`, in its order. */
export const EVENT_KINDS = [
  'ObjectCreated',
  'ObjectDeleted',
  'ObjectCopied',
  'ReplicationObjectCopied',
  'LifecycleTransitioned',
  'LifecycleExpired',
] as const;

export type DestinationType = 'webhook' | 'slack';
/** UI-only: how a Slack destination posts (the wire derives it from `url` vs `channel`). */
type SlackConnect = SlackMode;

interface ObjectSelectorWire {
  bucket?: string;
  prefix?: string;
  include?: string[];
  exclude?: string[];
}

/** One `destinations[]` entry, as the server GET returns it. */
export interface EventDestinationWire {
  name: string;
  type: DestinationType;
  /** Absent: on. */
  enabled?: boolean;
  url?: string;
  headers?: Record<string, string>;
  channel?: string;
  bot_token?: string;
  username?: string;
  icon_emoji?: string;
  events?: string[];
  select?: ObjectSelectorWire;
}

/** The wire shape of `event_delivery`. */
export interface EventDeliveryWire {
  enabled?: boolean;
  destinations?: EventDestinationWire[];
  allow_local?: boolean;
  tick_interval?: string;
  batch_size?: number;
  request_timeout?: string;
  max_attempts?: number;
  retry_base?: string;
  retry_max?: string;
  stale_claim_after?: string;
  delivered_retention?: string;
  delivered_max_rows?: number;
  prune_batch?: number;
}

export interface AdvancedSectionWebhookBody {
  event_delivery?: EventDeliveryWire;
}

export interface WebhookHeaderRow {
  id: string;
  name: string;
  /** Current value. Equals the sentinel while an untouched secret is masked. */
  value: string;
  /** The name as loaded ('' for a new row): a masked value cannot follow a rename. */
  origName: string;
  masked: boolean;
}

export interface DestinationRow {
  id: string;
  name: string;
  /** The name as loaded ('' for a new row): the server keeps secrets by name. */
  origName: string;
  type: DestinationType;
  /** Off: no event goes to it, and none is kept for it. */
  enabled: boolean;
  url: string;
  /** The URL as loaded ('' for a new row): a masked header goes only to it. */
  origUrl: string;
  /** True while `url` is the sentinel (every destination URL is a secret). */
  urlMasked: boolean;
  headerRows: WebhookHeaderRow[];
  slackConnect: SlackConnect;
  channel: string;
  botToken: string;
  botTokenMasked: boolean;
  username: string;
  iconEmoji: string;
  /** Empty = every kind. */
  events: string[];
  bucket: string;
  prefix: string;
  include: string[];
  exclude: string[];
}

export interface WebhookFormState {
  enabled: boolean;
  allow_local: boolean;
  destinations: DestinationRow[];
  tick_interval: string;
  batch_size: number;
  request_timeout: string;
  max_attempts: number;
  retry_base: string;
  retry_max: string;
  stale_claim_after: string;
  delivered_retention: string;
  delivered_max_rows: number;
  prune_batch: number;
}

/** Defaults mirror `EventDeliveryConfig::default` in src/config_sections.rs. */
export const EMPTY_FORM: WebhookFormState = {
  enabled: false,
  allow_local: false,
  destinations: [],
  tick_interval: '10s',
  batch_size: 50,
  request_timeout: '5s',
  max_attempts: 8,
  retry_base: '5s',
  retry_max: '5m',
  stale_claim_after: '60s',
  delivered_retention: '24h',
  delivered_max_rows: 10000,
  prune_batch: 100,
};

// Injected by the caller so this module stays pure.
type IdGen = () => string;

const isMasked = (v: string | undefined) => v === REDACTED_SENTINEL;

function destinationFromWire(d: EventDestinationWire, nextId: IdGen): DestinationRow {
  const sel = d.select ?? {};
  return {
    id: nextId(),
    name: d.name,
    origName: d.name,
    type: d.type === 'slack' ? 'slack' : 'webhook',
    enabled: d.enabled !== false,
    url: d.url ?? '',
    origUrl: d.url ?? '',
    urlMasked: isMasked(d.url),
    headerRows: Object.entries(d.headers ?? {}).map(([name, value]) => ({
      id: nextId(),
      name,
      value,
      origName: name,
      masked: isMasked(value),
    })),
    slackConnect: d.type === 'slack' && !d.url && (d.channel || d.bot_token) ? 'bot' : 'webhook',
    channel: d.channel ?? '',
    botToken: d.bot_token ?? '',
    botTokenMasked: isMasked(d.bot_token),
    username: d.username ?? '',
    iconEmoji: d.icon_emoji ?? '',
    events: [...(d.events ?? [])],
    bucket: sel.bucket ?? '',
    prefix: sel.prefix ?? '',
    include: [...(sel.include ?? [])],
    exclude: [...(sel.exclude ?? [])],
  };
}

/** Build the editor form state from a server wire body. */
export function formFromWire(raw: EventDeliveryWire | undefined, nextId: IdGen): WebhookFormState {
  const d = EMPTY_FORM;
  const ed = raw ?? {};
  return {
    enabled: ed.enabled ?? d.enabled,
    allow_local: ed.allow_local ?? d.allow_local,
    destinations: (ed.destinations ?? []).map((x) => destinationFromWire(x, nextId)),
    tick_interval: ed.tick_interval ?? d.tick_interval,
    batch_size: ed.batch_size ?? d.batch_size,
    request_timeout: ed.request_timeout ?? d.request_timeout,
    max_attempts: ed.max_attempts ?? d.max_attempts,
    retry_base: ed.retry_base ?? d.retry_base,
    retry_max: ed.retry_max ?? d.retry_max,
    stale_claim_after: ed.stale_claim_after ?? d.stale_claim_after,
    delivered_retention: ed.delivered_retention ?? d.delivered_retention,
    delivered_max_rows: ed.delivered_max_rows ?? d.delivered_max_rows,
    prune_batch: ed.prune_batch ?? d.prune_batch,
  };
}

/** A new destination with the first free name `<type>`, `<type>-2`, …. */
export function newDestination(nextId: IdGen, type: DestinationType, taken: string[]): DestinationRow {
  let name: string = type;
  for (let n = 2; taken.includes(name); n++) name = `${type}-${n}`;
  return {
    id: nextId(),
    name,
    origName: '',
    type,
    enabled: true,
    url: '',
    origUrl: '',
    urlMasked: false,
    headerRows: [],
    slackConnect: 'webhook',
    channel: '',
    botToken: '',
    botTokenMasked: false,
    username: '',
    iconEmoji: '',
    events: [],
    bucket: '',
    prefix: '',
    include: [],
    exclude: [],
  };
}

/** The patch of a type change: a masked secret of the old type has nothing to restore. */
export function changeType(row: DestinationRow, type: DestinationType): Partial<DestinationRow> {
  if (type === row.type) return {};
  const patch: Partial<DestinationRow> = { type };
  if (row.urlMasked) Object.assign(patch, { url: '', urlMasked: false });
  if (row.botTokenMasked) Object.assign(patch, { botToken: '', botTokenMasked: false });
  if (type === 'slack' && row.headerRows.some((h) => h.masked)) {
    patch.headerRows = row.headerRows.filter((h) => !h.masked);
  }
  return patch;
}

const URL_RE = /^https?:\/\/[^\s/$.?#].[^\s]*$/i;
// RFC 7230 token chars for header names.
const HEADER_NAME_RE = /^[!#$%&'*+\-.^_`|~0-9A-Za-z]+$/;
// `EventDeliveryConfig::destination_errors` name rule.
const NAME_RE = /^[A-Za-z0-9_.-]{1,64}$/;

interface ValidationResult {
  ok: boolean;
  errors: string[];
  /** The errors (a subset of `errors`) that only say a required field is still empty. */
  unfilled: string[];
  /** Wire body for the section PUT, only present when ok. */
  body?: AdvancedSectionWebhookBody;
}

/** The masked secrets of a row that the save sends as the sentinel, in words. */
function maskedSecrets(d: DestinationRow): string[] {
  return [
    d.urlMasked && (d.type === 'webhook' || d.slackConnect === 'webhook') ? 'URL' : '',
    d.botTokenMasked && d.type === 'slack' && d.slackConnect === 'bot' ? 'bot token' : '',
    ...(d.type === 'webhook' ? d.headerRows.filter((h) => h.masked).map((h) => `header ${h.origName}`) : []),
  ].filter(Boolean);
}

function destinationErrors(d: DestinationRow, allowLocal: boolean, names: string[], unfilled: string[]): string[] {
  const errors: string[] = [];
  const empty = (text: string) => {
    errors.push(text);
    unfilled.push(text);
  };
  const name = d.name.trim();
  const label = `Destination "${name || '(no name)'}"`;
  if (!NAME_RE.test(name)) {
    errors.push(`${label}: use 1 to 64 letters, digits, ".", "_" or "-" for the name.`);
  } else if (names.filter((n) => n === name).length > 1) {
    errors.push(`${label}: another destination has the same name.`);
  }
  const renamed = d.origName !== '' && name !== d.origName;
  const masked = maskedSecrets(d);
  if (renamed && masked.length > 0) {
    errors.push(
      `${label} was renamed from "${d.origName}": enter its ${masked.join(', ')} again (the saved values are kept by name).`,
    );
  }
  const url = d.url.trim();
  if (d.type === 'webhook') {
    if (d.urlMasked) {
      // The stored URL: the server checks it.
    } else if (!url) empty(`${label} needs a URL.`);
    else if (!URL_RE.test(url)) errors.push(`${label}: "${url}" is not a valid http(s) URL.`);
    else if (!allowLocal && /^http:\/\//i.test(url)) {
      errors.push(`${label} uses http://. Use https://, or turn on Allow local receivers.`);
    }
    for (const h of d.headerRows) {
      const hn = h.name.trim();
      if (!HEADER_NAME_RE.test(hn)) errors.push(`${label}: header name "${hn}" contains invalid characters.`);
      if (!h.masked && h.value === '') errors.push(`${label}: header "${hn}" has an empty value.`);
      if (h.masked && h.origName && hn !== h.origName) {
        errors.push(`${label}: header "${h.origName}" was renamed to "${hn}". Enter its value again.`);
      }
    }
    const kept = d.headerRows.filter((h) => h.masked).map((h) => h.origName);
    if (!renamed && d.origName !== '' && url !== d.origUrl.trim() && kept.length > 0) {
      errors.push(`${label}: the URL changed, so the saved value of header ${kept.join(', ')} does not go to it. Enter the value again.`);
    }
    const headerNames = d.headerRows.map((h) => h.name.trim().toLowerCase());
    if (new Set(headerNames).size !== headerNames.length) {
      errors.push(`${label}: two headers have the same name.`);
    }
  } else if (d.slackConnect === 'webhook') {
    if (!d.urlMasked && !url) empty(`${label} needs the Slack Incoming Webhook URL.`);
    else if (!d.urlMasked && !URL_RE.test(url)) errors.push(`${label}: the Incoming Webhook URL is not a valid URL.`);
  } else {
    if (!d.channel.trim()) empty(`${label} needs a channel.`);
    if (!d.botTokenMasked && !d.botToken.trim()) empty(`${label} needs a bot token.`);
  }
  return errors;
}

function destinationToWire(d: DestinationRow): EventDestinationWire {
  const out: EventDestinationWire = { name: d.name.trim(), type: d.type };
  if (!d.enabled) out.enabled = false;
  const opt = (v: string) => v.trim() || undefined;
  if (d.type === 'webhook') {
    out.url = d.urlMasked ? REDACTED_SENTINEL : d.url.trim();
    if (d.headerRows.length > 0) {
      out.headers = Object.fromEntries(
        d.headerRows.map((h) => [h.name.trim(), h.masked ? REDACTED_SENTINEL : h.value]),
      );
    }
  } else if (d.slackConnect === 'webhook') {
    out.url = d.urlMasked ? REDACTED_SENTINEL : d.url.trim();
    if (opt(d.username)) out.username = opt(d.username);
    if (opt(d.iconEmoji)) out.icon_emoji = opt(d.iconEmoji);
  } else {
    out.channel = d.channel.trim();
    out.bot_token = d.botTokenMasked ? REDACTED_SENTINEL : d.botToken.trim();
  }
  if (d.events.length > 0) out.events = EVENT_KINDS.filter((k) => d.events.includes(k));
  const select: ObjectSelectorWire = {};
  if (opt(d.bucket)) select.bucket = opt(d.bucket);
  if (d.prefix) select.prefix = d.prefix;
  const globs = (g: string[]) => g.map((x) => x.trim()).filter((x) => x.length > 0);
  if (globs(d.include).length > 0) select.include = globs(d.include);
  if (globs(d.exclude).length > 0) select.exclude = globs(d.exclude);
  if (Object.keys(select).length > 0) out.select = select;
  return out;
}

/** Validate the form and build the section PUT body. */
export function buildPayloadFromForm(form: WebhookFormState): ValidationResult {
  const errors: string[] = [];
  const unfilled: string[] = [];
  if (form.enabled && form.destinations.length === 0) {
    errors.push('Delivery is on but there is no destination. Add one, or turn delivery off.');
  }
  const names = form.destinations.map((d) => d.name.trim());
  for (const d of form.destinations) errors.push(...destinationErrors(d, form.allow_local, names, unfilled));

  // The names are the field labels of the page: a message names a field the way the page does.
  const durations: Array<[string, string, DurationLimit]> = [
    ['Tick interval', form.tick_interval, LIMITS.eventTick],
    ['Request timeout', form.request_timeout, LIMITS.eventRequestTimeout],
    ['Retry base', form.retry_base, LIMITS.eventRetry],
    ['Retry max', form.retry_max, LIMITS.eventRetry],
    ['Stale claim after', form.stale_claim_after, LIMITS.eventStaleClaim],
    ['Delivered retention', form.delivered_retention, LIMITS.eventRetention],
  ];
  for (const [field, text, limit] of durations) {
    const problem = durationError(text, { limit });
    if (problem) errors.push(`${field}: ${problem}`);
  }
  const numbers: Array<[string, number, number]> = [
    ['Batch size', form.batch_size, 1],
    ['Max attempts', form.max_attempts, 1],
    ['Delivered max rows', form.delivered_max_rows, 0],
    ['Prune batch', form.prune_batch, 0],
  ];
  for (const [field, v, min] of numbers) {
    if (!Number.isInteger(v) || v < min) errors.push(`${field} must be an integer ≥ ${min}.`);
  }
  if (errors.length > 0) return { ok: false, errors, unfilled };

  return {
    ok: true,
    errors: [],
    unfilled: [],
    body: {
      event_delivery: {
        enabled: form.enabled,
        destinations: form.destinations.map(destinationToWire),
        allow_local: form.allow_local,
        tick_interval: form.tick_interval.trim(),
        batch_size: form.batch_size,
        request_timeout: form.request_timeout.trim(),
        max_attempts: form.max_attempts,
        retry_base: form.retry_base.trim(),
        retry_max: form.retry_max.trim(),
        stale_claim_after: form.stale_claim_after.trim(),
        delivered_retention: form.delivered_retention.trim(),
        delivered_max_rows: form.delivered_max_rows,
        prune_batch: form.prune_batch,
      },
    },
  };
}

/** What differs between two header lists, by name only: a value may be a secret. */
function headerDifference(server: WebhookHeaderRow[], mine: WebhookHeaderRow[]): string {
  const [s, m] = [new Map(server.map((h) => [h.name, h])), new Map(mine.map((h) => [h.name, h]))];
  const onlyServer = [...s.keys()].filter((n) => !m.has(n));
  const onlyMine = [...m.keys()].filter((n) => !s.has(n));
  const changed = [...m.keys()].filter((n) => s.has(n) && (s.get(n)!.value !== m.get(n)!.value || s.get(n)!.masked !== m.get(n)!.masked));
  const names = (l: string[]) => l.map((n) => n || '(unnamed)').join(', ');
  const parts = [
    changed.length > 0 && `value changed: ${names(changed)}`,
    onlyServer.length > 0 && `only on the server: ${names(onlyServer)}`,
    onlyMine.length > 0 && `only in your draft: ${names(onlyMine)}`,
  ].filter(Boolean);
  return parts.length > 0 ? parts.join('; ') : 'the order differs';
}

/** How a staged delivery form merges onto a new read: flat settings, destinations by loaded name. */
export const webhookMergeSpec: MergeSpec<WebhookFormState> = {
  split: (f) => {
    const { destinations, ...top } = f;
    return { top: top as unknown as Rec, list: destinations as unknown as Rec[] };
  },
  join: (_mine, parts) => ({ ...(parts.top as unknown as Omit<WebhookFormState, 'destinations'>), destinations: (parts.list ?? []) as unknown as DestinationRow[] }),
  key: (r) => (typeof r.origName === 'string' && r.origName ? r.origName : `new:${String(r.id)}`),
  // origName/origUrl are the server's loaded values, never edited here: as leaves they follow the server.
  ignore: ['id'],
  canon: (field, v) =>
    field === 'headerRows' && Array.isArray(v) ? (v as WebhookHeaderRow[]).map(({ name, value, masked }) => ({ name, value, masked })) : v,
  // A header value may be a secret: a line names the headers only.
  format: (field, v) => (field === 'headerRows' && Array.isArray(v) ? (v.length === 0 ? 'none' : (v as WebhookHeaderRow[]).map((h) => h.name || '(unnamed)').join(', ')) : formatMergeValue(v)),
  difference: (field, server, mine) => (field === 'headerRows' && Array.isArray(server) && Array.isArray(mine) ? headerDifference(server as WebhookHeaderRow[], mine as WebhookHeaderRow[]) : undefined),
  recordLabel: (key, rec) => (key === null ? PAGE_TITLES.delivery : `Destination ${typeof rec?.name === 'string' && rec.name ? rec.name : '(new)'}`),
  fieldLabel: (field, key, rec) => (key !== null && field === 'url' && rec?.type === 'slack' ? SLACK_URL_LABEL : labelsOf(key === null ? DELIVERY_LABELS : DESTINATION_LABELS)(field)),
};
