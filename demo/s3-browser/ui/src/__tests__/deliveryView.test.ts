import { describe, expect, test } from 'vitest';
import {
  localReceiversSubtitle,
  DESTINATIONS_CAPTION,
  SECRET_MASK,
  allowLocalOnEffect,
  deleteEffect,
  destinationEffect,
  destinationErrors,
  destinationFormOf,
  destinationFormOfType,
  destinationLines,
  destinationOf,
  effectiveTick,
  headerErrors,
  hasTarget,
  toggleEffect,
  withToggled,
  isActive,
  keptSecrets,
  ATTEMPTS_CAPTION,
  maskedUrl,
  offEffect,
  onEffect,
  selectsNoMore,
  sendSubtitle,
  settingsOf,
  shortError,
  tuningEffect,
  tuningErrors,
  tuningFormOf,
  tuningPatch,
  whyNotApplied,
  withDestination,
  withoutDestination,
  type DeliveryContext,
  type Destination,
} from '../next/deliveryView';
import { needsAllowLocal } from '../next/outboundAddress';
import { citeProblems, fact } from '../test/serverFacts';

/**
 * The server facts every text of the Event Delivery page comes from. Each fact names the Rust code that holds it (file + token).
 * Each test row names the facts it holds to; the last tests fail when a fact has no row and no reason, or a token is gone.
 */
const FACTS = {
  append: fact('a write appends its event after the write, to a queue that one writer drains; the append is skipped when nothing reads the outbox (delivery active, or replication with an enabled rule, or a listener cursor active in the last hour)', ['event_outbox.rs', 'if !readers.any(current_unix_seconds())'], ['event_outbox.rs', 'config.replication.rules.iter().any(|r| r.enabled)'], ['event_outbox.rs', 'at.saturating_add(']),
  queueLoss: fact('a crash loses the events still in the append queue (the bound is the 65,536-entry queue, not a time)', ['event_outbox.rs', 'const APPEND_QUEUE_CAP: usize = 65_536;']),
  atLeastOnce: fact('a webhook post is settled with its batch; a crash before the settle posts it again after the stale claim (receivers deduplicate on event.id); a Slack success is saved right after its post', ['event_delivery.rs', 'event_outbox_settle_batch(&endpoints, &rows'], ['event_delivery.rs', 'stale_claim_after_secs(config),'], ['event_delivery.rs', 'pub(crate) fn saves_each_success(target: &DeliveryTarget) -> bool']),
  order: fact('rows are claimed oldest first; the posts of one object run in order; 8 objects at once, 1 post at a time with a Slack destination', ['event_outbox.rs', 'ORDER BY occurred_at ASC, id ASC LIMIT ?1'], ['event_delivery.rs', 'pub(crate) fn object_groups('], ['event_delivery.rs', 'const DELIVERY_CONCURRENCY: usize = 8;']),
  retry: fact('the next try waits retry_base doubled per attempt, at most retry_max; after max_attempts the event is failed', ['event_delivery.rs', 'let delay = base.saturating_mul(2_u64.saturating_pow(exponent)).min(max);'], ['event_delivery.rs', 'if attempts_after_claim >= config.max_attempts.max(1) as i64']),
  permanent: fact('an SSRF refusal of the URL, an invalid URL or header, or a config fault fails the event at once (no retry); a name that resolves to a refused address fails at connect, a send error that is retried', ['event_delivery.rs', 'const PERMANENT: &str = "[permanent] ";'], ['event_delivery.rs', 'let targets = delivery_targets(config, event).map_err(permanent)?;'], ['event_delivery.rs', 'if is_permanent_error(&err) {'], ['security.rs', 'resolved only to forbidden addresses']),
  success: fact('a webhook or an Incoming Webhook counts a 2xx; chat.postMessage counts {"ok": true}; the body of the answer is not read; redirects are not followed, so a 3xx is a failure', ['event_delivery.rs', 'if !response.status().is_success() {'], ['event_delivery.rs', 'fn slack_api_result(body: &Value)'], ['security.rs', 'redirect(reqwest::redirect::Policy::none())']),
  delivered: fact('an event is delivered when every destination that selects it took it; a retry skips the destinations that took it; with no destination that selects it, it is consumed as delivered', ['event_delivery.rs', 'if done.contains(&id) {'], ['event_delivery.rs', 'Settlement::Delivered { id: event.id }'], ['event_delivery.rs', 'filtered out or routed nowhere: consumed']),
  dedupe: fact('two destinations that post to the same receiver (same webhook URL or Slack channel) get one post, the first', ['event_delivery.rs', 'if seen.insert(target.receiver()) {']),
  byName: fact('the delivery state of an event per destination is kept by destination name', ['event_delivery.rs', 'endpoint_id(&format!("dest:{}", self.destination.name))']),
  secretsByName: fact('a masked secret is restored by destination name and field, only while the type and the URL stay the same; else, or with no stored value, the write is refused', ['api/admin/config/mod.rs', 'pub(super) fn preserve_event_delivery_secrets('], ['api/admin/config/mod.rs', '(Some(prev), None) => *value = prev.clone(),'], ['api/admin/config/mod.rs', '} else if !masked && stored.url != new.url {']),
  secretsFields: fact('the secrets are the header values, the bot token and the URL of every destination (the GET sends each as the mask)', ['config_sections.rs', 'pub fn secrets_mut(&mut self) -> Vec<(String, &mut String)> {'], ['config/mod.rs', 'if !holds_env_ref(value) {']),
  ssrf: fact('without allow_local an http:// URL, private and loopback addresses and the names localhost, *.internal, *.local and *.localdomain are refused (at apply, and again when the name resolves at each connect); with it they are allowed; metadata and link-local addresses stay refused; an apply that turns allow_local off while a destination needs it is refused', ['security.rs', 'let allow_http = matches!(kind, UrlKind::BackendDev);'], ['security.rs', 'const FORBIDDEN_SUFFIXES: &[&str] = &[".internal", ".local", ".localdomain"];'], ['security.rs', 'fn ip_is_metadata_service(ip: IpAddr) -> bool {'], ['config_sections.rs', 'pub fn needs_allow_local(&self) -> Vec<String> {'], ['security.rs', 'SsrfGuardedResolver::new(kind)']),
  tls: fact('the delivery client is reqwest with its default certificate checks; no setting turns them off', ['event_delivery.rs', 'crate::security::guarded_reqwest_client(kind).map_err(|e| {'], ['security.rs', 'let builder = reqwest::Client::builder().redirect(']),
  noSignature: fact('a webhook request carries the JSON body, user-agent and the static headers; it has no signature', ['event_delivery.rs', '.header("user-agent", "deltaglider-proxy-event-outbox");']),
  payload: fact('the body is {schema: deltaglider.event.v2, event} with id, kind, bucket, key, source, occurred_at and payload only (no delivery state: no attempts, claim or last error); for an upload the payload has the size, storage type and ETag; a delete has no size or ETag; no user name and no client address', ['event_delivery.rs', 'pub const WEBHOOK_SCHEMA: &str = "deltaglider.event.v2";'], ['event_delivery.rs', 'body: serde_json::to_value(EventWebhookPayload::of(event)).unwrap_or(Value::Null),'], ['api/handlers/object_helpers.rs', '"content_length": content_length,'], ['api/handlers/object_helpers.rs', '"etag": result.metadata.etag(),']),
  off: fact('while delivery is off a check deletes the events that were never tried (and delivered ones) up to the floor: with replication off, up to a replication cursor active in the last hour, else everything; with it on, up to its active cursor, nothing without one; tried events stay. A new write appends its event only while a reader exists: delivery active, a replication rule on, or a cursor active in the last hour', ['event_delivery.rs', 'pub(crate) fn inactive_prune_floor('], ['event_delivery.rs', 'active_cursor.or(max_id)'], ['event_outbox.rs', 'const SQL_PRUNE_BELOW_FLOOR: &str = "DELETE FROM event_outbox'], ['event_outbox.rs', 'pub fn config_has_outbox_readers(']),
  failedStay: fact('the inactive prune never deletes a failed or retrying event; while delivery is on, failed events age out max(delivered_retention, 24h) after failed_at, never above the active listener cursor, and not at all when prune_batch is 0', ['event_outbox.rs', 'const SQL_PRUNE_BELOW_FLOOR: &str = "DELETE FROM event_outbox'], ['event_delivery.rs', 'const FAILED_ROW_MAX_AGE_SECS: i64 = 24 * 60 * 60;'], ['event_delivery.rs', 'let failed_window = retention.max(FAILED_ROW_MAX_AGE_SECS);'], ['event_outbox.rs', "WHERE status = 'failed' AND failed_at < ?1 AND id <= ?2"], ['event_delivery.rs', 'Ok(n) if (n as u32) >= batch && batch > 0 => {}']),
  test: fact('POST event-delivery/test posts one DeliveryTest event to a saved destination, also while it or delivery is off, and writes no event row', ['event_delivery.rs', 'pub async fn send_test('], ['api/admin/event_outbox.rs', 'pub async fn delivery_test('], ['event_delivery.rs', 'pub const TEST_EVENT_KIND: &str = "DeliveryTest";']),
  requeue: fact('a requeue sets a failed event pending, due now, with attempts 0, so it gets every attempt again; it posts the stored event (same id) to the destinations that did not take it', ['event_outbox.rs', 'const SQL_REQUEUE_FAILED: &str = "UPDATE event_outbox']),
  perNode: fact('the jobs DB that holds the event log is never synced; the config sync moves only the IAM database, so each instance appends and sends the events of the writes it served, with the YAML of this instance', ['config_db/jobs_db.rs', '.with_file_name("deltaglider_jobs.db")'], ['config_db_sync.rs', 'pub async fn upload(&self, data: Vec<u8>)']),
  tick: fact('the dispatcher checks every tick_interval (default 10s, at least 1s)', ['event_delivery.rs', 'const DEFAULT_TICK: Duration = Duration::from_secs(10);'], ['config_sections.rs', 'EVENT_TICK: DurationRange = DurationRange::secs(1, 3600);']),
  timeout: fact('each request has request_timeout (default 5s, at least 500ms)', ['event_delivery.rs', 'const DEFAULT_TIMEOUT: Duration = Duration::from_secs(5);'], ['config_sections.rs', 'EVENT_REQUEST_TIMEOUT: DurationRange = DurationRange::millis(500, 600000);']),
  targetRule: fact('a webhook needs a url; a Slack destination needs a url or a channel with a bot token, and no headers; delivery is active when on with one valid destination that is not enabled: false', ['config_sections.rs', '(webhook) needs a `url`'], ['config_sections.rs', '`headers` are for type webhook'], ['config_sections.rs', 'self.enabled && self.enabled_destinations().any(|d| d.target().is_ok())']),
  ifMatch: fact('the ETag of the advanced section holds one hash per field, and a PUT with If-Match is refused (409) only when a field that it sends changed, here event_delivery', ['api/admin/config/version.rs', 'pub(in crate::api::admin) fn if_match_conflicts(']),
  prune: fact('a check runs at most 50 rounds of prune_batch rows per prune; prune_batch 0 runs none', ['event_delivery.rs', 'const PRUNE_MAX_ROUNDS: u32 = 50;'], ['event_delivery.rs', 'Ok(n) if (n as u32) >= batch && batch > 0 => {}']),
  envRef: fact('GET masks the secrets of a destination, but not a ${env:NAME} reference; the file keeps every value as written', ['config/mod.rs', 'if !holds_env_ref(value) {'], ['config/mod.rs', 'fn redact_for_persist(&self) -> Self {']),
  lastError: fact('an error names the destination type and name, every URL in it becomes <url>, at most 1000 bytes (then "...")', ['event_delivery.rs', 'truncate_error(&redact_urls_in_text(error))'], ['event_delivery.rs', 'const MAX_ERROR_LEN: usize = 1000;'], ['event_delivery.rs', 'format!("{kind} {}", self.destination.name)']),
};
type Fact = keyof typeof FACTS;
const used = new Set<Fact>();
const holds = (...facts: Fact[]) => facts.forEach((f) => used.add(f));
/** Facts that no text states, with the reason (a page that says nothing about them cannot be wrong about them). */
const UNSTATED: Partial<Record<Fact, string>> = {
  queueLoss: 'the page makes no claim on crash loss (the Event Log page shows what was written)',
  order: 'the page makes no claim on order',
  tls: 'no TLS setting exists, so the page shows none',
  test: 'Send Test Event shows the answer of the proxy, not a text of this file',
  lastError: 'the page shows the server text as it came, cut to 300 characters',
  perNode: 'stated in the page caption (checked in the page test)',
  ifMatch: 'checked by the list-edit tests below and the write path, not a text',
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
    expect(effectiveTick({ tick: '2h' })).toBe('1h');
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
    expect(maskedUrl('${env:HOOK_URL}')).toBe('URL from environment variable HOOK_URL');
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
    const m = destinationFormOf(hook({ url: SECRET_MASK }));
    expect(m.url).toBe('');
    expect(m.urlStored).toBe(true);
    expect(destinationOf(m).url).toBe(SECRET_MASK);
    expect(keptSecrets(m)).toEqual(['the URL']);
    expect(destinationErrors(m, hook({ url: SECRET_MASK }), [], false).url).toBeUndefined();
    expect(destinationOf({ ...m, url: 'https://new.example/in' }).url).toBe('https://new.example/in');
    expect(destinationLines(hook({ url: SECRET_MASK }))[0]).toBe('Webhook with a stored URL');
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
    expect(destinationFormOf(null, ['slack']).name).toBe('webhook');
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
    expect(errs({ url: 'https://a.example', headers: [{ id: 'x', name: 'X-Key', value: '', stored: false }] }).headers).toMatch(/Header 1: enter a value/);
    expect(errs({ url: 'https://a.example', headers: [{ id: 'x', name: 'X-Key', value: '', stored: true }] }).headers).toBeUndefined();
    expect(errs({ url: 'https://a.example', headers: [{ id: 'x', name: 'A', value: '1', stored: false }, { id: 'y', name: 'a', value: '2', stored: false }] }).headers).toBe('Header 2: another header has this name');
    expect(errs({ type: 'slack', slackConnect: 'bot' }).channel).toMatch(/Enter a channel/);
    expect(errs({ type: 'slack', slackConnect: 'bot', channel: '#x' }).botToken).toMatch(/bot token/);
    expect(errs({ type: 'slack', slackConnect: 'webhook' }).slackUrl).toMatch(/Incoming Webhook URL/);
    expect(errs({ url: 'https://a.example', include: 'a{b' }).include).toMatch(/\{/);
  });

  test('a new URL with a kept header is refused before the server refuses it', () => {
    holds('secretsByName');
    const held = hook({ url: SECRET_MASK, headers: { Authorization: SECRET_MASK } });
    const f = { ...destinationFormOf(held), url: 'https://other.example/in' };
    expect(destinationErrors(f, held, [], false).headers).toBe('The URL changed, so the stored value of Authorization does not go to it: type the value again, or remove the header');
    expect(destinationErrors({ ...f, headers: [{ ...f.headers[0], value: 'Bearer x' }] }, held, [], false).headers).toBeUndefined();
    expect(destinationErrors({ ...f, headers: [] }, held, [], false).headers).toBeUndefined();
    expect(destinationErrors(destinationFormOf(held), held, [], false).headers).toBeUndefined();
    const env = hook({ url: '${env:HOOK_URL}', headers: { Authorization: SECRET_MASK } });
    expect(destinationErrors(destinationFormOf(env), env, [], false).headers).toBeUndefined();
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
      [/Events that wait in the event log now and new events of every kind for every object go to Webhook https:\/\/hooks\.example\.com\/…/, /names its id, kind, bucket and key; the event of an upload adds its size, storage type and ETag/, /It holds no delivery state, such as attempts or errors/], [/token=abc/, /last delivery error/]],
    [['payload'], 'a new destination while delivery is off says nothing is sent', () => destinationEffect(null, hook({ name: 'new' }), ctx({}, { enabled: false })), true, false, [/Delivery is off, so nothing is sent until it is on/], []],
    [['payload'], 'a URL to a new host says the events go there', () => destinationEffect(hook({ headers: { Authorization: SECRET_MASK } }), hook({ url: 'https://evil.example/in', headers: { Authorization: 'Bearer typed' } }), ctx()), true, false,
      [/go to Webhook https:\/\/evil\.example\/… from now, also the events that wait for a retry/], [/Bearer typed/]],
    [['secretsByName'], 'a new host with a typed header value names no stored value', () => destinationEffect(hook({ headers: { Authorization: SECRET_MASK } }), hook({ url: 'https://new.example/in', headers: { Authorization: 'Bearer typed' } }), ctx()), true, false,
      [/from now/], [/stored values/, /Bearer typed/]],
    [['secretsFields'], 'a new Slack Incoming Webhook URL moves the messages', () => destinationEffect(slackHook(), slackHook({ url: 'https://hooks.slack.com/services/T/B/new' }), ctx()), true, false,
      [/go to Slack Incoming Webhook from now/], [/services\/T\/B/]],
    [['secretsFields'], 'a kept Slack URL moves nothing', () => destinationEffect(slackHook(), slackHook({ events: ['ObjectCreated'] }), ctx()), false, false,
      [/From now it gets events of kind object created for every object/], [/from now, also/]],
    [['byName'], 'a rename says the delivery state follows the name', () => destinationEffect(hook(), hook({ name: 'ci-hook-2' }), ctx()), true, false,
      [/keeps the delivery state by name, so ci-hook-2 counts as a new receiver/], []],
    [['delivered'], 'a wider selection warns', () => destinationEffect(hook({ events: ['ObjectCreated'], select: { bucket: 'releases' } }), hook({ select: { bucket: 'releases' } }), ctx()), true, false,
      [/From now it gets events of every kind for objects in releases/, /more objects or kinds than before/], []],
    [['delivered'], 'a narrower selection does not warn', () => destinationEffect(hook(), hook({ events: ['ObjectDeleted'], select: { bucket: 'releases', prefix: 'app/' } }), ctx()), false, false,
      [/From now it gets events of kind object deleted for objects in releases\/app\//], [/more objects/]],
    [['dedupe'], 'a second destination to the same URL is posted once', () => destinationEffect(null, hook({ name: 'copy' }), ctx()), true, false, [/ci-hook posts to the same receiver: an event that both select is posted once/], []],
    [['dedupe', 'secretsFields'], 'two stored URLs are not known to be the same receiver', () => destinationEffect(hook({ url: SECRET_MASK }), hook({ url: SECRET_MASK, events: ['ObjectCreated'] }), ctx({}, { destinations: [hook({ url: SECRET_MASK }), hook({ name: 'other', url: SECRET_MASK })] })), false, false,
      [/From now it gets events of kind object created/], [/same receiver/, /__redacted__/]],
    [['delivered'], 'the case of a bucket and a prefix stays, the words around them are lowercase', () => destinationEffect(hook(), hook({ events: ['ObjectCreated', 'ObjectDeleted'], select: { bucket: 'Rel', prefix: 'App/' } }), ctx()), false, false,
      [/From now it gets events of kinds object created, object deleted for objects in Rel\/App\//], [/events of object/]],
    [['delivered'], 'an edit that changes nothing says nothing', () => destinationEffect(hook(), hook(), ctx()), false, false, [], [/./]],
    [['delivered', 'byName'], 'a delete says its waiting events are not sent to it', () => deleteEffect(hook(), ctx({}, { destinations: [hook(), slackBot()] })), true, true,
      [/No event goes to ci-hook after this. Events that wait for it now are not sent to it/, /no other destination selects counts as delivered/], [/delivery stops/]],
    [['off', 'append'], 'deleting the last destination stops delivery and says what is lost', () => deleteEffect(hook(), ctx()), true, true,
      [/It is the last destination that is on, so delivery stops/, /never tried are deleted from the next check on \(one every 10s\)/, /retrying event gets its next try/], [/counts as delivered/]],
    [['off', 'append', 'failedStay', 'tick'], 'off with replication off deletes never-tried events at the next check', () => offEffect(ctx()), true, true,
      [/No event is sent while delivery is off/, /never tried are deleted from the next check on \(one every 10s\)/, /Events of new writes are not kept, except for an hour after event-driven replication last read the event log/, /a failed event stays in the Event Log while delivery is off/], [/events of new writes are not kept\. /]],
    [['off', 'append', 'failedStay'], 'off with a replication rule on deletes after replication reads them', () => offEffect(ctx({ replication: { enabled: true, ruleOn: true } })), true, true,
      [/deleted after event-driven replication reads them, and so are the events of new writes/], [/next check on/]],
    [['off', 'append', 'failedStay'], 'off with replication on and no rule keeps what waits but not new events', () => offEffect(ctx({ replication: { enabled: true, ruleOn: false } })), true, false,
      [/Events of new writes are kept only until an hour after event-driven replication last read the event log/, /Events that wait now are kept, except those that event-driven replication read in the last hour/], [/Events of new writes are not kept/]],
    [['off', 'append', 'failedStay'], 'off with replication not known covers each branch', () => offEffect(ctx({ replication: null })), true, true,
      [/deleted when no replication rule reads them/, /kept only while a replication rule reads them/], []],
    [['payload', 'delivered'], 'on names the waiting events and the destinations', () => onEffect(ctx({}, { destinations: [hook(), hook({ name: 'broken', url: '' })] })), true, false,
      [/Delivery sends the 3 events that wait in the event log, and each new event to the destinations that select it: ci-hook$/m, /names its id, kind, bucket and key/], [/broken/]],
    [['payload'], 'on with nothing waiting', () => onEffect(ctx({ pending: 0 })), true, false, [/^Delivery sends each new event to/], [/wait/]],
    [['ssrf'], 'allow local says what it opens and what stays refused', () => allowLocalOnEffect(), true, false,
      [/http:\/\/ URLs, to private and loopback addresses, and to localhost and names that end in \.internal, \.local or \.localdomain/, /Cloud-metadata and link-local addresses stay refused/], []],
    [['success', 'permanent', 'retry', 'atLeastOnce', 'noSignature', 'delivered'], 'the destinations caption', () => ({ lines: [DESTINATIONS_CAPTION], warn: false, destructive: false }), false, false,
      [/a webhook or a Slack Incoming Webhook answered with a 2xx status, and a Slack bot token post got "ok": true/, /A redirect counts as a failure/, /gets another try later, until Attempts are used up/, /An error that no retry can fix, such as a URL that the address rule refuses or an invalid header, fails the event at once/, /ignore a repeated event id/, /no signature/],
      [/2xx status;/]],
    [['prune'], 'a lower count limit says how fast a check prunes', () => tuningEffect({ ...tuningFormOf(settingsOf(undefined)), deliveredMaxRows: '500' }, settingsOf(undefined)), false, false,
      [/Delivered events over 500 leave the Event Log while delivery is on, at most 5,000 per check/], [/from the next check on/]],
    [['prune'], 'with Prune Batch 0 a count limit does nothing', () => tuningEffect({ ...tuningFormOf(settingsOf({ prune_batch: 0 })), deliveredMaxRows: '500' }, settingsOf({ prune_batch: 0 })), false, false,
      [/Prune Batch is 0, so this limit does not apply/], []],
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
    expect(tuningErrors({ ...f, maxAttempts: '0' }).maxAttempts).toBe('Enter a whole number from 1 to 1,000,000');
    expect(tuningErrors({ ...f, maxAttempts: '1000001' }).maxAttempts).toBe('Enter a whole number from 1 to 1,000,000');
    expect(tuningErrors({ ...f, pruneBatch: '-1' }).pruneBatch).toBe('Enter a whole number from 0 to 4,294,967,295');
    expect(tuningErrors({ ...f, tick: 'soon' }).tick).toMatch(/duration/);
    expect(tuningErrors({ ...f, tick: '0s' }).tick).toBe('Enter 1s or more.');
    expect(tuningErrors({ ...f, retryMax: '0' }).retryMax).toBe('Enter 1s or more.');
    expect(tuningErrors({ ...f, tick: '2h' }).tick).toBe('Enter 1h or less.');
    expect(tuningErrors({ ...f, deliveredRetention: '99999999999y' }).deliveredRetention).toBe('Enter 3650d or less.');
    expect(tuningErrors({ ...f, deliveredRetention: '0s' })).toEqual({});
    expect(tuningPatch({ ...f, maxAttempts: '3', tick: ' 1s ' }, s)).toEqual({ max_attempts: 3, tick_interval: '1s' });
    expect(tuningPatch(f, s)).toEqual({});
  });
});

describe('deliveryView: review fixes', () => {
  test('a ${env:NAME} value, stored or new, is left to the server (its allowlist decides)', () => {
    holds('envRef');
    const held = hook({ url: '${env:HOOK_URL}' });
    expect(destinationErrors(destinationFormOf(held), held, [], false).url).toBeUndefined();
    expect(destinationErrors({ ...destinationFormOf(null), url: '${env:OTHER}' }, null, [], false).url).toBeUndefined();
    expect(destinationErrors({ ...destinationFormOf(null), url: '${env:OTHER:-https://a.example/}' }, null, [], false).url).toBeUndefined();
    expect(destinationErrors({ ...destinationFormOf(null), type: 'slack', slackUrl: '${env:NEW_SLACK}' }, null, [], false).slackUrl).toBeUndefined();
    expect(destinationErrors({ ...destinationFormOf(null), url: '${env:bad name}' }, null, [], false).url).toMatch(/http/);
    const slack = slackHook({ url: '${env:SLACK_URL}' });
    const f = destinationFormOf(slack);
    expect(f.slackUrlStored).toBe(false);
    expect(destinationErrors(f, slack, [], false).slackUrl).toBeUndefined();
    expect(destinationOf(f).url).toBe('${env:SLACK_URL}');
    expect(destinationLines(held)[0]).toBe('Webhook URL from environment variable HOOK_URL');
  });

  test('spaces in a field of a stored secret keep the stored secret; spaces in a new header value are no value', () => {
    holds('secretsByName');
    const b = { ...destinationFormOf(slackBot()), botToken: '   ' };
    expect(destinationOf(b).bot_token).toBe(SECRET_MASK);
    expect(destinationErrors(b, slackBot(), [], false).botToken).toBeUndefined();
    const h = destinationFormOf(hook({ headers: { Authorization: SECRET_MASK } }));
    expect(destinationOf({ ...h, headers: [{ ...h.headers[0], value: '  ' }] }).headers).toEqual({ Authorization: SECRET_MASK });
    expect(keptSecrets({ ...h, headers: [{ ...h.headers[0], value: '  ' }] })).toEqual(['the value of header Authorization']);
    const n = { ...destinationFormOf(null), url: 'https://a.example', headers: [{ id: 'x', name: 'X-Key', value: '  ', stored: false }] };
    expect(destinationErrors(n, null, [], false).headers).toMatch(/Header 1: enter a value/);
  });

  test('without Allow Local Receivers the form refuses what the server refuses', () => {
    holds('ssrf');
    const errs = (url: string, allow = false) => destinationErrors({ ...destinationFormOf(null), url }, null, [], allow).url;
    for (const u of ['http://hooks.example.com/x', 'https://localhost/x', 'https://127.0.0.1:8080/x', 'https://10.1.2.3/x', 'https://192.168.1.4/x', 'https://172.20.0.1/x', 'https://[::1]/x', 'https://svc.internal/x', 'https://printer.local/x'])
      expect(errs(u), u).toMatch(/Allow Local Receivers/);
    expect(errs('https://hooks.example.com/x')).toBeUndefined();
    expect(errs('https://172.32.0.1/x')).toBeUndefined();
    expect(errs('https://localhost/x', true)).toBeUndefined();
  });

  test('every range the server refuses needs Allow Local Receivers, and no other', () => {
    holds('ssrf');
    const needs = needsAllowLocal;
    for (const u of [
      'https://100.64.0.1/', 'https://100.101.102.103/', 'https://100.127.255.254/', 'https://198.18.0.1/', 'https://198.19.255.1/',
      'https://192.0.0.8/', 'https://192.0.2.1/', 'https://198.51.100.7/', 'https://203.0.113.9/', 'https://224.0.0.1/', 'https://239.1.2.3/',
      'https://255.255.255.255/', 'https://0.1.2.3/', 'https://169.254.10.1/',
      'https://[::ffff:10.0.0.1]/', 'https://[::10.0.0.1]/', 'https://[64:ff9b::a00:1]/', 'https://[64:ff9b:1::1]/', 'https://[2002:a00:1::]/',
      'https://[2001:0:0:0:0:0:f5ff:fffe]/', 'https://[fd00::1]/', 'https://[fc00::1]/', 'https://[fe80::1]/', 'https://[ff02::1]/', 'https://[::]/',
      'https://10.0.0.5.nip.io/', 'https://hook.10.0.0.5.example.com/', 'https://app-10-0-0-5.sslip.io/', 'https://0a000005.nip.io/', 'https://--1.sslip.io/',
      'https://metadata/',
    ])
      expect(needs(u), u).toBe(true);
    for (const u of ['https://[fc1::1]/', 'https://100.128.0.1/', 'https://100.63.0.1/', 'https://198.20.0.1/', 'https://8.8.8.8/', 'https://[2001:db8::1]/', 'https://[2002:808:808::]/', 'https://1.2.3.example.com/', 'https://app-10-0-0-5.example.com/', 'https://0a000005.example.com/', 'https://hooks.example.com/'])
      expect(needs(u), u).toBe(false);
  });

  test('a list edit that no longer applies names its reason', () => {
    holds('byName');
    const a = hook();
    const taken = [a, hook({ name: 'webhook', url: 'https://c.example/' })];
    const taken2 = 'A destination named webhook exists now, so nothing was saved: another admin added it, or an earlier save of yours went through. Look at the list, then choose another name if needed';
    expect(whyNotApplied(taken, null, hook({ name: 'webhook' }))).toBe(taken2);
    expect(whyNotApplied(taken, a, hook({ name: 'webhook' }))).toBe(taken2);
    expect(whyNotApplied([], a, a)).toBe('The destination changed or was removed in the meantime, so nothing was saved');
  });

  test('the Send Events subtitle says what the server does', () => {
    holds('targetRule');
    expect(sendSubtitle({ enabled: true, destinations: [hook()] })).toBe('Events go to the destinations that select them');
    expect(sendSubtitle({ enabled: true, destinations: [hook({ url: '' })] })).toBe('No destination has a receiver, so no event is sent');
    expect(sendSubtitle({ enabled: false, destinations: [hook()] })).toBe('No event is sent');
    expect(sendSubtitle({ enabled: false, destinations: [] })).toBe('Add a destination first');
    expect(sendSubtitle({ enabled: false, destinations: [hook({ url: '' })] })).toBe('No destination has a receiver: give one a URL or a Slack connection first');
  });

  test('the header caption names every bad row', () => {
    const f = { ...destinationFormOf(null), url: 'https://a.example', headers: [
      { id: 'a', name: 'Bad Name', value: 'x', stored: false },
      { id: 'b', name: 'X-Ok', value: 'y', stored: false },
      { id: 'c', name: 'X-Empty', value: '', stored: false },
    ] };
    expect(destinationErrors(f, null, [], false).headers).toBe('Header 1: name "Bad Name" is not valid: use letters, digits and - only. Header 3: enter a value');
  });

  test('an untouched empty header row has no error and is not saved; a value without a name asks for the name (R16-6)', () => {
    const empty = { id: 'a', name: '', value: '', stored: false };
    const f = { ...destinationFormOf(null), url: 'https://a.example', headers: [empty] };
    expect(headerErrors(f.headers)).toEqual({});
    expect(destinationErrors(f, null, [], false).headers).toBeUndefined();
    expect(destinationOf(f).headers).toBeUndefined();
    const f2 = { ...f, headers: [empty, { id: 'b', name: 'X-Ok', value: 'y', stored: false }] };
    expect(destinationOf(f2).headers).toEqual({ 'X-Ok': 'y' });
    expect(headerErrors([{ ...empty, value: 'secret' }])).toEqual({ a: 'enter a header name' });
    expect(headerErrors([{ ...empty, name: '  ' }])).toEqual({});
  });

  test('the captions of Attempts and of the list say when a failed event leaves and which errors are retried', () => {
    holds('failedStay', 'permanent', 'requeue');
    expect(ATTEMPTS_CAPTION).toBe('Tries before an event fails. While delivery is on, a failed event leaves the Event Log 24h after it failed, or after Keep Delivered Events For when that is longer. It stays while Prune Batch is 0, and while event-driven replication did not read it yet. Requeue in the Event Log gives it all its attempts again');
    expect(DESTINATIONS_CAPTION).toMatch(/An error that no retry can fix, such as a URL that the address rule refuses or an invalid header, fails the event at once\. A name that resolves to a refused address fails when the post connects, and gets its other tries/);
  });
});

describe('deliveryView: a destination that is off', () => {
  const off = hook({ enabled: false });
  test('it does not make delivery active, and the subtitle says so', () => {
    holds('targetRule');
    expect(isActive({ enabled: true, destinations: [off] })).toBe(false);
    expect(sendSubtitle({ enabled: true, destinations: [off] })).toBe('No destination with a receiver is on, so no event is sent');
    expect(sendSubtitle({ enabled: false, destinations: [off] })).toBe('No destination with a receiver is on: turn one on first');
  });
  test('turning off the last one stops delivery; another one that is off does not count', () => {
    const last = toggleEffect(hook(), false, ctx({}, { destinations: [hook(), slackBot({ enabled: false })] }));
    expect(last.lines.join('. ')).toMatch(/last destination that is on, so delivery stops/);
    const more = toggleEffect(hook(), false, ctx({}, { destinations: [hook(), slackBot()] }));
    expect(more.lines.join('. ')).not.toMatch(/delivery stops/);
    expect(more.lines.join('. ')).toMatch(/counts as delivered at its next try/);
  });
  test('the form keeps it off, and the toggle writes only false', () => {
    expect(destinationOf(destinationFormOf(off)).enabled).toBe(false);
    expect(destinationOf(destinationFormOf(hook()))).not.toHaveProperty('enabled');
    expect(withToggled([off], off, true)![0]).not.toHaveProperty('enabled');
    expect(withToggled([hook()], hook(), false)![0].enabled).toBe(false);
    expect(withToggled([], off, true)).toBeNull();
  });
});

test('every server fact is held by a text row or has a reason', () => {
  void text;
  const missing = (Object.keys(FACTS) as Fact[]).filter((f) => !used.has(f) && !UNSTATED[f]);
  expect(missing).toEqual([]);
});

test('every cite of a server fact names code that holds its token', () => {
  expect(citeProblems(FACTS)).toEqual([]);
});

// R19-9: the Allow Local Receivers text names at most three destinations and counts the rest.
test('the local receivers subtitle stays short for many destinations', () => {
  const many = Array.from({ length: 60 }, (_, i) => `hook-${i}`);
  const text = localReceiversSubtitle(true, many);
  expect(text).toBe('hook-0, hook-1, hook-2 and 57 more post to http:// or a local address: change or remove them before you turn this off');
  expect(localReceiversSubtitle(true, ['a'])).toBe('a posts to http:// or a local address: change or remove it before you turn this off');
  expect(localReceiversSubtitle(false, many)).toBe('Only https:// URLs on public addresses');
  expect(localReceiversSubtitle(true, [])).toMatch(/^URLs on http:\/\/ and on private/);
});

describe('R38-10: the type of a new destination moves its default name', () => {
  test('an untouched default name follows the type, with the first free number', () => {
    const f = destinationFormOf(null, []);
    expect(destinationFormOfType(f, 'slack', []).name).toBe('slack');
    expect(destinationFormOfType(destinationFormOfType(f, 'slack', []), 'webhook', []).name).toBe('webhook');
    expect(destinationFormOfType(f, 'slack', ['slack', 'slack-2']).name).toBe('slack-3');
    expect(destinationFormOfType(destinationFormOf(null, ['webhook']), 'slack', ['webhook']).name).toBe('slack');
  });
  test('a name that the user wrote stays', () => {
    const f = { ...destinationFormOf(null, []), name: 'release-alerts' };
    expect(destinationFormOfType(f, 'slack', []).name).toBe('release-alerts');
    expect(destinationFormOfType(f, 'slack', []).type).toBe('slack');
  });
});
