import { expect, test } from 'vitest';
import {
  buildPayloadFromForm,
  changeType,
  formFromWire,
  newDestination,
  type EventDeliveryWire,
  type EventDestinationWire,
  type WebhookFormState,
  webhookMergeSpec,
} from '../components/webhookDeliveryPayload';
import { threeWay } from '../draftMerge';

// REDACTED_SENTINEL of src/config.rs: the cross-language secret mask.
const SENTINEL = '__redacted__';

function ids(): () => string {
  let n = 0;
  return () => `r${n++}`;
}

// The panel's pick → edit → toPayload pipeline.
function build(wire: EventDeliveryWire, edit?: (f: WebhookFormState) => void) {
  const form = formFromWire(wire, ids());
  edit?.(form);
  return buildPayloadFromForm(form);
}
function sent(wire: EventDeliveryWire, edit?: (f: WebhookFormState) => void): EventDestinationWire[] {
  const res = build(wire, edit);
  expect(res.errors).toEqual([]);
  return res.body!.event_delivery!.destinations!;
}

const HOOK: EventDestinationWire = {
  name: 'audit',
  type: 'webhook',
  url: SENTINEL,
  headers: { authorization: SENTINEL },
};
const SLACK_URL: EventDestinationWire = { name: 'releases-chat', type: 'slack', url: SENTINEL, username: 'DG' };
const SLACK_BOT: EventDestinationWire = {
  name: 'backup-alerts',
  type: 'slack',
  channel: 'C_BACKUPS',
  bot_token: SENTINEL,
  events: ['ObjectDeleted', 'ObjectCreated'],
  select: { bucket: 'db-archive', prefix: 'nightly/', include: ['**/*.dump'], exclude: ['**/golden/**'] },
};

test('an untouched form sends every destination back as it came, masks included', () => {
  const out = sent({ enabled: true, destinations: [HOOK, SLACK_URL, SLACK_BOT] });
  expect(out).toEqual([
    HOOK,
    SLACK_URL,
    // events come back in the canonical kind order
    { ...SLACK_BOT, events: ['ObjectCreated', 'ObjectDeleted'] },
  ]);
});

test('the whole list is sent, so a removed destination or header is simply absent', () => {
  const out = sent({ enabled: true, destinations: [HOOK, SLACK_URL] }, (f) => {
    f.destinations = f.destinations.filter((d) => d.name !== 'releases-chat');
    f.destinations[0].headerRows = [];
  });
  expect(out).toEqual([{ name: 'audit', type: 'webhook', url: HOOK.url }]);
});

test('a retyped secret is sent as typed; the mask is never sent for it', () => {
  const out = sent({ destinations: [HOOK, SLACK_BOT] }, (f) => {
    f.destinations[0].headerRows[0] = { ...f.destinations[0].headerRows[0], value: 'Bearer new', masked: false };
    Object.assign(f.destinations[1], { botToken: 'xoxb-new', botTokenMasked: false });
  });
  expect(out[0].headers).toEqual({ authorization: 'Bearer new' });
  expect(out[1].bot_token).toBe('xoxb-new');
});

test('a rename of a destination with a masked secret asks for the secret again', () => {
  const res = build({ destinations: [SLACK_BOT] }, (f) => {
    f.destinations[0].name = 'renamed';
  });
  expect(res.ok).toBe(false);
  expect(res.errors.join('\n')).toMatch(/renamed from "backup-alerts": enter its bot token again/);
  // With the token retyped, the rename goes through.
  const ok = build({ destinations: [SLACK_BOT] }, (f) => {
    Object.assign(f.destinations[0], { name: 'renamed', botToken: 'xoxb-1', botTokenMasked: false });
  });
  expect(ok.errors).toEqual([]);
});

test('a masked webhook URL goes back as the mask, and a rename asks for it again', () => {
  const [row] = formFromWire({ destinations: [HOOK] }, ids()).destinations;
  expect(row.urlMasked).toBe(true);
  expect(sent({ destinations: [HOOK] })[0].url).toBe(SENTINEL);
  const typed = sent({ destinations: [{ ...HOOK, headers: {} }] }, (f) => Object.assign(f.destinations[0], { url: 'https://new.example/in', urlMasked: false }));
  expect(typed[0].url).toBe('https://new.example/in');
  const renamed = build({ destinations: [HOOK] }, (f) => {
    f.destinations[0].name = 'renamed';
  });
  expect(renamed.errors.join('\n')).toMatch(/renamed from "audit": enter its URL, header authorization again/);
});

test('a masked header cannot follow a new URL; a new allow_local keeps every masked secret', () => {
  const url = build({ destinations: [HOOK] }, (f) => Object.assign(f.destinations[0], { url: 'https://other.example/in', urlMasked: false }));
  expect(url.errors).toContain('Destination "audit": the URL changed, so the saved value of header authorization does not go to it. Enter the value again.');
  const typed = build({ destinations: [HOOK] }, (f) => {
    Object.assign(f.destinations[0], { url: 'https://other.example/in', urlMasked: false });
    f.destinations[0].headerRows[0] = { ...f.destinations[0].headerRows[0], value: 'Bearer x', masked: false };
  });
  expect(typed.errors).toEqual([]);
  const local = build({ destinations: [HOOK, SLACK_BOT] }, (f) => {
    f.allow_local = true;
  });
  expect(local.errors).toEqual([]);
  expect(build({ allow_local: true, destinations: [HOOK] }).errors).toEqual([]);
});

test('a masked header cannot follow a rename of the header', () => {
  const res = build({ destinations: [HOOK] }, (f) => {
    f.destinations[0].headerRows[0].name = 'x-token';
  });
  expect(res.errors).toContain('Destination "audit": header "authorization" was renamed to "x-token". Enter its value again.');
});

test('a Slack destination sends only the fields of its way to connect', () => {
  const both: EventDestinationWire = { name: 's', type: 'slack', url: 'https://hooks.slack.com/services/T/B/x' };
  const asBot = sent({ destinations: [both] }, (f) => {
    Object.assign(f.destinations[0], { slackConnect: 'bot', channel: '#ops', botToken: 'xoxb-1' });
  });
  expect(asBot).toEqual([{ name: 's', type: 'slack', channel: '#ops', bot_token: 'xoxb-1' }]);
  expect(formFromWire({ destinations: [SLACK_BOT] }, ids()).destinations[0].slackConnect).toBe('bot');
  expect(formFromWire({ destinations: [SLACK_URL] }, ids()).destinations[0].slackConnect).toBe('webhook');
});

test('a type change drops the masked secrets of the old type', () => {
  const [slack] = formFromWire({ destinations: [SLACK_URL] }, ids()).destinations;
  expect(changeType(slack, 'webhook')).toEqual({ type: 'webhook', url: '', urlMasked: false });
  const [hook] = formFromWire({ destinations: [HOOK] }, ids()).destinations;
  expect(changeType(hook, 'slack')).toEqual({ type: 'slack', url: '', urlMasked: false, headerRows: [] });
  expect(changeType(hook, 'webhook')).toEqual({});
});

test('the selector sends only what is set', () => {
  const out = sent({ destinations: [{ name: 'h', type: 'webhook', url: 'https://a.example/x' }] }, (f) => {
    Object.assign(f.destinations[0], { bucket: ' releases ', include: [' *.zip ', ''], exclude: [] });
  });
  expect(out[0].select).toEqual({ bucket: 'releases', include: ['*.zip'] });
});

test('validation names each destination fault', () => {
  const cases: Array<[EventDestinationWire, string]> = [
    [{ name: 'bad name', type: 'webhook', url: 'https://a.example/x' }, 'Destination "bad name": use 1 to 64 letters'],
    [{ name: 'h', type: 'webhook' }, 'Destination "h" needs a URL.'],
    [{ name: 'h', type: 'webhook', url: 'ftp://x' }, 'is not a valid http(s) URL'],
    [{ name: 'h', type: 'webhook', url: 'http://127.0.0.1/x' }, 'uses http://. Use https://, or turn on Allow local receivers.'],
    [{ name: 'h', type: 'webhook', url: 'https://a.example/x', headers: { 'bad name': 'v' } }, 'header name "bad name" contains invalid characters'],
    [{ name: 's', type: 'slack' }, 'Destination "s" needs the Slack Incoming Webhook URL.'],
    [{ name: 's', type: 'slack', bot_token: 'xoxb-1' }, 'Destination "s" needs a channel.'],
    [{ name: 's', type: 'slack', channel: '#ops' }, 'Destination "s" needs a bot token.'],
  ];
  for (const [d, msg] of cases) {
    expect(build({ destinations: [d] }).errors.join('\n'), d.name).toContain(msg);
  }
  const dup = build({ destinations: [HOOK, { ...HOOK, headers: {} }] });
  expect(dup.errors).toContain('Destination "audit": another destination has the same name.');
  expect(build({ allow_local: true, destinations: [{ name: 'h', type: 'webhook', url: 'http://127.0.0.1/x' }] }).errors).toEqual([]);
});

test('delivery on with no destination is refused', () => {
  expect(build({ enabled: true }).errors).toEqual([
    'Delivery is on but there is no destination. Add one, or turn delivery off.',
  ]);
  expect(build({ enabled: false }).ok).toBe(true);
});

test('a new destination takes the first free name of its type', () => {
  const next = ids();
  expect(newDestination(next, 'webhook', []).name).toBe('webhook');
  expect(newDestination(next, 'webhook', ['webhook', 'webhook-2']).name).toBe('webhook-3');
  expect(newDestination(next, 'slack', ['webhook']).name).toBe('slack');
});

test('tuning fields keep their validation', () => {
  const res = build({ destinations: [HOOK] }, (f) => {
    f.tick_interval = 'soon';
    f.batch_size = 0;
  });
  expect(res.errors).toEqual(['Tick interval: "soon" is not a duration. Write a number and a unit, for example 30s, 5m or 1h.', 'Batch size must be an integer ≥ 1.']);
});

test('enabled round-trips: absent is on, and only false is written', () => {
  expect(sent({ destinations: [HOOK] })[0]).not.toHaveProperty('enabled');
  expect(sent({ destinations: [{ ...HOOK, enabled: true }] })[0]).not.toHaveProperty('enabled');
  expect(sent({ destinations: [{ ...HOOK, enabled: false }] })[0].enabled).toBe(false);
});

test('review N2: after a merge that takes the server URL, the saved header goes with it (no false refusal)', () => {
  const wire = (url: string): EventDeliveryWire => ({ enabled: true, destinations: [{ name: 'audit', type: 'webhook', url, headers: { 'x-auth': SENTINEL } }] });
  const base = formFromWire(wire('https://hooks.example.com/a'), ids());
  const server = formFromWire(wire('https://hooks.example.com/b'), ids());
  const mine: WebhookFormState = { ...base, destinations: [{ ...base.destinations[0], events: ['ObjectDeleted'] }] };
  const out = threeWay(mine, base, server, webhookMergeSpec);
  expect(out.conflicts).toEqual([]);
  expect(out.merged.destinations[0].url).toBe('https://hooks.example.com/b');
  const res = buildPayloadFromForm(out.merged);
  expect(res.errors).toEqual([]);
  expect(res.body!.event_delivery!.destinations![0]).toMatchObject({ url: 'https://hooks.example.com/b', headers: { 'x-auth': SENTINEL } });
});
