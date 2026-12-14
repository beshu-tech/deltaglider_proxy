import { describe, expect, test } from 'vitest';
import {
  SECRET_MASK,
  allowLocalOnEffect,
  deleteEffect,
  destinationEffect,
  destinationErrors,
  destinationFormOf,
  destinationLines,
  destinationOf,
  effectiveTick,
  hasTarget,
  isActive,
  keptSecrets,
  maskedUrl,
  offEffect,
  onEffect,
  selectsNoMore,
  settingsOf,
  shortError,
  tuningErrors,
  tuningFormOf,
  tuningPatch,
  withDestination,
  withoutDestination,
  type DeliveryContext,
  type Destination,
} from '../next/deliveryView';

/**
 * The server facts every text of the Event Delivery page comes from (checked in the source, file:line).
 * Each test row names the facts it holds to; the last test fails when a fact has no row and no reason.
 */
const FACTS = {
  append: 'event_outbox.rs:1386-1399, 1415: a write appends its event after the write, to a queue that one writer drains; the append is skipped when nothing reads the outbox (delivery active, or replication with an enabled rule, or a listener cursor active in the last hour)',
  queueLoss: 'event_outbox.rs:1390-1396: a crash loses the events still in the append queue (the bound is the 65,536-entry queue, not a time)',
  atLeastOnce: 'event_delivery.rs:861-866, 1112-1121: a webhook post is settled with its batch; a crash before the settle posts it again after the stale claim (receivers deduplicate on event.id); a Slack success is saved right after its post',
  order: 'event_delivery.rs:803-812, 990-1022: rows are claimed oldest first; the posts of one object run in order; 8 objects at once, 1 post at a time with a Slack destination',
  retry: 'event_delivery.rs:1189-1214: the next try waits retry_base doubled per attempt, at most retry_max; after max_attempts the event is failed',
  permanent: 'event_delivery.rs:362-371, 1094-1098: an SSRF refusal, an invalid URL or header, or a config fault fails the event at once (no retry)',
  success: 'event_delivery.rs:563-569, 592-595, 625-631, 33-43: a webhook or an Incoming Webhook counts a 2xx; chat.postMessage counts {"ok": true}; the body of the answer is not read; security.rs:569: redirects are not followed, so a 3xx is a failure',
  delivered: 'event_delivery.rs:1122-1177: an event is delivered when every destination that selects it took it; a retry skips the destinations that took it; with no destination that selects it, it is consumed as delivered',
  dedupe: 'event_delivery.rs:165-193: two destinations that post to the same receiver (same webhook URL or Slack channel) get one post, the first',
  byName: 'event_delivery.rs:128-134: the delivery state of an event per destination is kept by destination name',
  secretsByName: 'api/admin/config/mod.rs:514-552: a masked secret is restored by destination name and field; with no stored value the write is refused',
  secretsFields: 'config_sections.rs:1140-1160: the secrets are the header values, the bot token and a Slack URL; a webhook URL is not a secret (the GET sends it as stored)',
  ssrf: 'config_sections.rs:1191-1199, 1257-1301; event_delivery.rs:253-268; security.rs:565-576: without allow_local an http:// URL and private, loopback and metadata addresses are refused (at apply, and again at each connect); with it, http:// and private and loopback addresses are allowed, metadata stays refused',
  tls: 'security.rs:565-576: the delivery client is reqwest with its default certificate checks; no setting turns them off',
  noSignature: 'event_delivery.rs:534-571: a webhook request carries the JSON body, user-agent and the static headers; it has no signature',
  payload: 'event_delivery.rs:65-69, 503-511; event_outbox.rs:174-191; api/handlers/object_helpers.rs:357-375: the body is {schema: deltaglider.event.v1, event} with id, kind, bucket, key, source, times, attempts, the last error, and for a client write the size, storage type and ETag; no user name and no client address',
  off: 'event_delivery.rs:666-674, 705-743; event_outbox.rs:939-970: while delivery is off a check deletes the events that were never tried (and delivered ones) up to the floor: everything when replication is off, up to the replication cursor when it is on, nothing without an active cursor; tried events stay',
  failedStay: 'event_delivery.rs:719-743: the inactive prune never deletes a failed or retrying event; event_delivery.rs:936-946: while delivery is on, failed events age out after max(delivered_retention, 24h)',
  noTest: 'api/admin/mod.rs and demo.rs:316-329: the admin API has no test-delivery route; the event-outbox routes are list, requeue and purge-failed',
  requeue: 'event_outbox.rs:789-829: a requeue sets a failed event pending, due now; it keeps its attempts, so one more failure fails it again; it posts the stored event (same id) to the destinations that did not take it',
  perNode: 'event_outbox.rs:1307-1335; config_db/jobs_db.rs: the event log is the node-local jobs DB and the settings are the YAML of this instance; each instance sends the events of the writes it served',
  tick: 'event_delivery.rs:1181-1187: the dispatcher checks every tick_interval (default 10s, at least 1s)',
  timeout: 'event_delivery.rs:450-457: each request has request_timeout (default 5s, at least 500ms)',
  targetRule: 'config_sections.rs:1105-1138, 1176-1179: a webhook needs a url; a Slack destination needs a url or a channel with a bot token, and no headers; delivery is active when on with one valid destination',
  ifMatch: 'api/admin/config/section_level.rs:198-201, 248: a section GET sends its version as ETag; a PUT with If-Match on an older version is refused (409)',
  lastError: 'event_delivery.rs:296-325, 423-425: an error is stored with every URL cut to scheme://host/<redacted>, at most 1000 bytes',
} as const;
type Fact = keyof typeof FACTS;
const used = new Set<Fact>();
const holds = (...facts: Fact[]) => facts.forEach((f) => used.add(f));
/** Facts that no text states, with the reason (a page that says nothing about them cannot be wrong about them). */
const UNSTATED: Partial<Record<Fact, string>> = {
  queueLoss: 'the page makes no claim on crash loss (the Event Log page shows what was written)',
  atLeastOnce: 'stated in the destinations caption only as "receivers should ignore a repeated event id" (checked in the page test)',
  order: 'the page makes no claim on order',
  permanent: 'the page makes no claim on which errors skip the retries',
  tls: 'no TLS setting exists, so the page shows none',
  noTest: 'the page has no Test Delivery action (a cut; reported as a server gap)',
  requeue: 'Requeue lives on the Event Log page, which states it',
  lastError: 'the page shows the server text as it came, cut to 300 characters',
  success: 'stated in the destinations caption (checked in the page test)',
  noSignature: 'stated in the destinations caption (checked in the page test)',
  perNode: 'stated in the page caption (checked in the page test)',
  ifMatch: 'checked by the list-edit tests below and the write path, not a text',
  retry: 'the tuning dialog names the fields; the server clamps them',
  timeout: 'the tuning dialog validates the 500ms minimum',
};

const hook = (over: Partial<Destination> = {}): Destination => ({ name: 'ci-hook', type: 'webhook', url: 'https://hooks.example.com/dg?token=abc', ...over });
const slackHook = (over: Partial<Destination> = {}): Destination => ({ name: 'ops-slack', type: 'slack', url: SECRET_MASK, ...over });
const slackBot = (over: Partial<Destination> = {}): Destination => ({ name: 'ops-bot', type: 'slack', channel: '#deploys', bot_token: SECRET_MASK, ...over });
const ctx = (over: Partial<DeliveryContext> = {}, settings: Partial<ReturnType<typeof settingsOf>> = {}): DeliveryContext => ({
  settings: { ...settingsOf({ enabled: true, destinations: [hook()] }), ...settings },
  pending: 3,
  replication: { enabled: false, ruleOn: false },
  ...over,
});
const text = (e: { lines: string[] }) => e.lines.join('. ');

describe('deliveryView: settings and rows', () => {
  test('defaults are the server defaults, and the effective tick follows the server clamp', () => {
    holds('tick');
    const s = settingsOf(undefined);
    expect(s).toMatchObject({ enabled: false, allowLocal: false, tick: '10s', batchSize: 50, requestTimeout: '5s', maxAttempts: 8, retryBase: '5s', retryMax: '5m', deliveredRetention: '24h' });
    expect(effectiveTick({ tick: 'junk' })).toBe('10s');
    expect(effectiveTick({ tick: '200ms' })).toBe('1s');
    expect(effectiveTick({ tick: '30s' })).toBe('30s');
  });

  test('a destination has a target only by the server rule; delivery is active only when on with one', () => {
    holds('targetRule');
    expect(hasTarget(hook())).toBe(true);
    expect(hasTarget(hook({ url: '  ' }))).toBe(false);
    expect(hasTarget(hook({ channel: '#x' }))).toBe(false);
    expect(hasTarget(slackHook())).toBe(true);
    expect(hasTarget(slackBot())).toBe(true);
    expect(hasTarget(slackBot({ bot_token: '' }))).toBe(false);
    expect(hasTarget(slackHook({ channel: '#x', bot_token: 't' }))).toBe(false);
    expect(hasTarget(slackHook({ headers: { A: 'b' } }))).toBe(false);
    expect(isActive({ enabled: true, destinations: [hook({ url: '' })] })).toBe(false);
    expect(isActive({ enabled: false, destinations: [hook()] })).toBe(false);
    expect(isActive({ enabled: true, destinations: [hook({ url: '' }), slackBot()] })).toBe(true);
  });

  test('a list never shows a URL path, query or credentials, nor a stored secret', () => {
    holds('secretsFields');
    expect(maskedUrl('https://user:pw@hooks.example.com:8443/services/T0/B0/secret?x=1')).toBe('https://hooks.example.com:8443/…');
    expect(maskedUrl('https://hooks.example.com')).toBe('https://hooks.example.com');
    expect(maskedUrl('https://hooks.example.com/?token=abc')).toBe('https://hooks.example.com/…');
    expect(maskedUrl(SECRET_MASK)).toBe('Stored URL');
    expect(maskedUrl('not a url')).toBe('Not a valid URL');
    const all = [hook({ headers: { Authorization: SECRET_MASK } }), slackHook(), slackBot()].flatMap(destinationLines).join('\n');
    expect(all).not.toMatch(/token=abc|__redacted__|secret|xoxb/);
    expect(all).toContain('Headers Authorization (values hidden)');
    expect(all).toContain('Slack channel #deploys');
  });

  test('a long server error is cut', () => {
    holds('lastError');
    expect(shortError('x'.repeat(400))).toHaveLength(301);
    expect(shortError(' ok ')).toBe('ok');
  });
});

describe('deliveryView: the destination form keeps stored secrets out of the form and sends the mask back', () => {
  test('a stored destination opens with empty secret fields that keep the stored values', () => {
    holds('secretsByName', 'secretsFields');
    const f = destinationFormOf(hook({ headers: { Authorization: SECRET_MASK } }));
    expect(f.headers).toEqual([{ id: 'h0', name: 'Authorization', value: '', stored: true }]);
    expect(f.url).toBe('https://hooks.example.com/dg?token=abc');
    expect(destinationOf(f).headers).toEqual({ Authorization: SECRET_MASK });
    const s = destinationFormOf(slackHook());
    expect(s.slackUrl).toBe('');
    expect(s.slackUrlStored).toBe(true);
    expect(destinationOf(s).url).toBe(SECRET_MASK);
    const b = destinationFormOf(slackBot());
    expect(b.slackConnect).toBe('bot');
    expect(b.botToken).toBe('');
    expect(destinationOf(b)).toEqual({ name: 'ops-bot', type: 'slack', channel: '#deploys', bot_token: SECRET_MASK });
  });

  test('a typed secret replaces the stored one; the other mode or type sends nothing of the old secret', () => {
    holds('secretsFields', 'targetRule');
    const f = { ...destinationFormOf(hook({ headers: { Authorization: SECRET_MASK } })) };
    f.headers = [{ ...f.headers[0], value: 'Bearer new' }];
    expect(destinationOf(f).headers).toEqual({ Authorization: 'Bearer new' });
    const toSlack = { ...destinationFormOf(hook({ headers: { Authorization: SECRET_MASK } })), type: 'slack' as const, slackUrl: 'https://hooks.slack.com/services/T/B/C' };
    expect(destinationOf(toSlack)).toEqual({ name: 'ci-hook', type: 'slack', url: 'https://hooks.slack.com/services/T/B/C' });
    const toBot = { ...destinationFormOf(slackHook()), slackConnect: 'bot' as const, channel: '#x', botToken: 'xoxb-1' };
    expect(destinationOf(toBot)).toEqual({ name: 'ops-slack', type: 'slack', channel: '#x', bot_token: 'xoxb-1' });
  });

  test('a new destination gets the first free name, and every selection field round-trips', () => {
    expect(destinationFormOf(null, ['webhook', 'webhook-2']).name).toBe('webhook-3');
    const d = hook({ events: ['ObjectDeleted', 'ObjectCreated'], select: { bucket: 'releases', prefix: 'app/', include: ['**/*.zip'], exclude: ['**/tmp/**'] } });
    expect(destinationOf(destinationFormOf(d))).toEqual({ ...d, events: ['ObjectCreated', 'ObjectDeleted'] });
  });

  test('errors: the name rule, the URL policy, headers, Slack fields and globs', () => {
    holds('ssrf', 'targetRule');
    const errs = (over: Partial<ReturnType<typeof destinationFormOf>>, allowLocal = false, held: Destination | null = null) =>
      destinationErrors({ ...destinationFormOf(held), ...over }, held, ['taken'], allowLocal);
    expect(errs({ name: 'bad name', url: 'https://a.example' }).name).toMatch(/1 to 64/);
    expect(errs({ name: 'taken', url: 'https://a.example' }).name).toMatch(/Another destination/);
    expect(errs({ url: '' }).url).toMatch(/Enter the URL/);
    expect(errs({ url: 'http://10.0.0.5/hook' }).url).toMatch(/Allow Local Receivers/);
    expect(errs({ url: 'http://10.0.0.5/hook' }, true).url).toBeUndefined();
    expect(errs({ url: 'https://a.example', headers: [{ id: 'x', name: 'Bad Name', value: 'v', stored: false }] }).headers).toMatch(/not valid/);
    expect(errs({ url: 'https://a.example', headers: [{ id: 'x', name: 'X-Key', value: '', stored: false }] }).headers).toMatch(/Enter a value/);
    expect(errs({ url: 'https://a.example', headers: [{ id: 'x', name: 'X-Key', value: '', stored: true }] }).headers).toBeUndefined();
    expect(errs({ url: 'https://a.example', headers: [{ id: 'x', name: 'A', value: '1', stored: false }, { id: 'y', name: 'a', value: '2', stored: false }] }).headers).toMatch(/same name/);
    expect(errs({ type: 'slack', slackConnect: 'bot' }).channel).toMatch(/Enter a channel/);
    expect(errs({ type: 'slack', slackConnect: 'bot', channel: '#x' }).botToken).toMatch(/bot token/);
    expect(errs({ type: 'slack', slackConnect: 'webhook' }).slackUrl).toMatch(/Incoming Webhook URL/);
    expect(errs({ url: 'https://a.example', include: 'a{b' }).include).toMatch(/\{/);
  });

  test('a rename with a kept secret is refused before the server refuses it', () => {
    holds('secretsByName');
    const held = hook({ headers: { Authorization: SECRET_MASK } });
    const f = { ...destinationFormOf(held), name: 'renamed' };
    expect(keptSecrets(f)).toEqual(['the value of header Authorization']);
    expect(destinationErrors(f, held, [], false).name).toMatch(/keeps stored secrets by destination name/);
    const typed = { ...f, headers: [{ ...f.headers[0], value: 'Bearer x' }] };
    expect(destinationErrors(typed, held, [], false).name).toBeUndefined();
    const removed = { ...f, headers: [] };
    expect(destinationErrors(removed, held, [], false).name).toBeUndefined();
  });
});

describe('deliveryView: list edits never write over a change made elsewhere', () => {
  test('withDestination and withoutDestination', () => {
    holds('ifMatch');
    const a = hook();
    const b = slackBot();
    expect(withDestination([a], null, b)).toEqual([a, b]);
    expect(withDestination([a, b], null, hook({ name: 'ops-bot' }))).toBeNull();
    expect(withDestination([a, b], a, hook({ url: 'https://new.example/' }))).toEqual([hook({ url: 'https://new.example/' }), b]);
    expect(withDestination([hook({ url: 'https://other.example' }), b], a, hook({ url: 'https://new.example/' }))).toBeNull();
    expect(withDestination([b], a, a)).toBeNull();
    expect(withDestination([a, b], a, hook({ name: 'ops-bot' }))).toBeNull();
    expect(withoutDestination([a, b], a)).toEqual([b]);
    expect(withoutDestination([hook({ events: ['ObjectCreated'] }), b], a)).toBeNull();
  });
});

describe('deliveryView: what a change does (server facts in each row)', () => {
  // [facts, name, effect, warn, destructive, must contain, must not contain]
  const rows: Array<[Fact[], string, () => { lines: string[]; warn: boolean; destructive: boolean }, boolean, boolean, RegExp[], RegExp[]]> = [
    [['delivered', 'payload', 'byName'], 'a new webhook says where events go and what they hold', () => destinationEffect(null, hook({ name: 'new' }), ctx()), true, false,
      [/Events that wait in the event log now and new events of every kind of event for every object go to Webhook https:\/\/hooks\.example\.com\/…/, /names the bucket and the key of its object, with its size and ETag/], [/token=abc/]],
    [['payload'], 'a new destination while delivery is off says nothing is sent', () => destinationEffect(null, hook({ name: 'new' }), ctx({}, { enabled: false })), true, false, [/Delivery is off, so nothing is sent until it is on/], []],
    [['secretsByName', 'payload'], 'a URL to a new host with kept headers says the stored values go there', () => destinationEffect(hook({ headers: { Authorization: SECRET_MASK } }), hook({ url: 'https://evil.example/in', headers: { Authorization: SECRET_MASK } }), ctx()), true, false,
      [/go to Webhook https:\/\/evil\.example\/… from now, also the events that wait for a retry/, /The stored values of Authorization go to evil\.example too/], []],
    [['secretsByName'], 'a URL on the same host with kept headers names no header leak', () => destinationEffect(hook({ headers: { Authorization: SECRET_MASK } }), hook({ url: 'https://hooks.example.com/other', headers: { Authorization: SECRET_MASK } }), ctx()), true, false,
      [/from now/], [/stored values/]],
    [['secretsByName'], 'a new host with a typed header value names no stored value', () => destinationEffect(hook({ headers: { Authorization: SECRET_MASK } }), hook({ url: 'https://new.example/in', headers: { Authorization: 'Bearer typed' } }), ctx()), true, false,
      [/from now/], [/stored values/, /Bearer typed/]],
    [['secretsFields'], 'a new Slack Incoming Webhook URL moves the messages', () => destinationEffect(slackHook(), slackHook({ url: 'https://hooks.slack.com/services/T/B/new' }), ctx()), true, false,
      [/go to Slack Incoming Webhook from now/], [/services\/T\/B/]],
    [['secretsFields'], 'a kept Slack URL moves nothing', () => destinationEffect(slackHook(), slackHook({ events: ['ObjectCreated'] }), ctx()), false, false,
      [/From now it gets object created for every object/], [/from now, also/]],
    [['byName'], 'a rename says the delivery state follows the name', () => destinationEffect(hook(), hook({ name: 'ci-hook-2' }), ctx()), true, false,
      [/keeps the delivery state by name, so ci-hook-2 counts as a new receiver/], []],
    [['delivered'], 'a wider selection warns', () => destinationEffect(hook({ events: ['ObjectCreated'], select: { bucket: 'releases' } }), hook({ select: { bucket: 'releases' } }), ctx()), true, false,
      [/From now it gets every kind of event for objects in releases/, /more objects or kinds than before/], []],
    [['delivered'], 'a narrower selection does not warn', () => destinationEffect(hook(), hook({ events: ['ObjectDeleted'], select: { bucket: 'releases', prefix: 'app/' } }), ctx()), false, false,
      [/From now it gets object deleted for objects in releases\/app\//], [/more objects/]],
    [['dedupe'], 'a second destination to the same URL is posted once', () => destinationEffect(null, hook({ name: 'copy' }), ctx()), true, false, [/ci-hook posts to the same receiver: an event that both select is posted once/], []],
    [['delivered'], 'an edit that changes nothing says nothing', () => destinationEffect(hook(), hook(), ctx()), false, false, [], [/./]],
    [['delivered', 'byName'], 'a delete says its waiting events are not sent to it', () => deleteEffect(hook(), ctx({}, { destinations: [hook(), slackBot()] })), true, true,
      [/No event goes to ci-hook after this. Events that wait for it now are not sent to it/, /no other destination selects counts as delivered/], [/delivery stops/]],
    [['off', 'append'], 'deleting the last destination stops delivery and says what is lost', () => deleteEffect(hook(), ctx()), true, true,
      [/It is the last destination, so delivery stops/, /never tried are deleted from the next check on \(one every 10s\)/, /retrying event gets its next try/], [/counts as delivered/]],
    [['off', 'append', 'failedStay', 'tick'], 'off with replication off deletes never-tried events at the next check', () => offEffect(ctx()), true, true,
      [/No event is sent while delivery is off/, /never tried are deleted from the next check on \(one every 10s\), and events of new writes are not kept/, /failed event stays in the Event Log/], []],
    [['off', 'append', 'failedStay'], 'off with a replication rule on deletes after replication reads them', () => offEffect(ctx({ replication: { enabled: true, ruleOn: true } })), true, true,
      [/deleted after event-driven replication reads them, and so are the events of new writes/], [/next check on/]],
    [['off', 'append', 'failedStay'], 'off with replication on and no rule keeps what waits but not new events', () => offEffect(ctx({ replication: { enabled: true, ruleOn: false } })), true, false,
      [/Events of new writes are not kept/, /Events that wait now are kept, except those that event-driven replication read in the last hour/], []],
    [['off', 'append', 'failedStay'], 'off with replication not known covers each branch', () => offEffect(ctx({ replication: null })), true, true,
      [/deleted when no replication rule reads them/, /kept only while a replication rule reads them/], []],
    [['payload', 'delivered'], 'on names the waiting events and the destinations', () => onEffect(ctx({}, { destinations: [hook(), hook({ name: 'broken', url: '' })] })), true, false,
      [/Delivery sends the 3 events that wait in the event log, and each new event to the destinations that select it: ci-hook$/m, /bucket and the key/], [/broken/]],
    [['payload'], 'on with nothing waiting', () => onEffect(ctx({ pending: 0 })), true, false, [/^Delivery sends each new event to/], [/wait/]],
    [['ssrf'], 'allow local says what it opens and that metadata stays refused', () => allowLocalOnEffect(), true, false, [/http:\/\/ URLs and to private and loopback addresses/, /Cloud-metadata addresses stay refused/], []],
  ];
  test.each(rows)('%j %s', (facts, _name, effect, warn, destructive, must, mustNot) => {
    holds(...facts);
    const e = effect();
    expect(e.warn).toBe(warn);
    expect(e.destructive).toBe(destructive);
    const t = e.lines.join('\n');
    for (const m of must) expect(t).toMatch(m);
    for (const m of mustNot) expect(t).not.toMatch(m);
  });

  test('selectsNoMore: every part the same or narrower', () => {
    const base = hook({ events: ['ObjectCreated', 'ObjectDeleted'], select: { bucket: 'b', prefix: 'a/', include: ['*.zip', '*.tar'], exclude: ['tmp/*'] } });
    expect(selectsNoMore(base, base)).toBe(true);
    expect(selectsNoMore(base, hook({ ...base, events: ['ObjectCreated'] }))).toBe(true);
    expect(selectsNoMore(base, hook({ ...base, events: [] }))).toBe(false);
    expect(selectsNoMore(base, hook({ ...base, select: { ...base.select, bucket: '' } }))).toBe(false);
    expect(selectsNoMore(base, hook({ ...base, select: { ...base.select, prefix: 'a/b/' } }))).toBe(true);
    expect(selectsNoMore(base, hook({ ...base, select: { ...base.select, prefix: '' } }))).toBe(false);
    expect(selectsNoMore(base, hook({ ...base, select: { ...base.select, include: [] } }))).toBe(false);
    expect(selectsNoMore(base, hook({ ...base, select: { ...base.select, include: ['*.zip'] } }))).toBe(true);
    expect(selectsNoMore(base, hook({ ...base, select: { ...base.select, exclude: [] } }))).toBe(false);
  });
});

describe('deliveryView: tuning', () => {
  test('errors follow the server minimums, and the patch holds only changed fields', () => {
    holds('timeout', 'retry', 'tick');
    const s = settingsOf(undefined);
    const f = tuningFormOf(s);
    expect(tuningErrors(f)).toEqual({});
    expect(tuningErrors({ ...f, requestTimeout: '500ms' })).toEqual({});
    expect(tuningErrors({ ...f, requestTimeout: '100ms' }).requestTimeout).toMatch(/500ms/);
    expect(tuningErrors({ ...f, batchSize: '501' }).batchSize).toMatch(/1 to 500/);
    expect(tuningErrors({ ...f, maxAttempts: '0' }).maxAttempts).toMatch(/1 or more/);
    expect(tuningErrors({ ...f, tick: 'soon' }).tick).toMatch(/duration/);
    expect(tuningErrors({ ...f, deliveredRetention: '0s' })).toEqual({});
    expect(tuningPatch({ ...f, maxAttempts: '3', tick: ' 1s ' }, s)).toEqual({ max_attempts: 3, tick_interval: '1s' });
    expect(tuningPatch(f, s)).toEqual({});
  });
});

test('every server fact is held by a text row or has a reason', () => {
  void text;
  const missing = (Object.keys(FACTS) as Fact[]).filter((f) => !used.has(f) && !UNSTATED[f]);
  expect(missing).toEqual([]);
});
