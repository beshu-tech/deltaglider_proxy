import { fireEvent, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { RouterProvider } from 'react-aria-components';
import { beforeEach, expect, test, vi } from 'vitest';
import { ToastProvider } from '../kit/Toast';
import { DeliveryView } from '../next/DeliveryPage';
import { gone, json, mockFetch, type RecordedRequest } from '../test/fetchMock';
import { renderWithQuery } from '../test/render';

const ADVANCED = '/_/api/admin/config/section/advanced';
const STORAGE = '/_/api/admin/config/section/storage';
const MASK = '__redacted__';
const HOOK = { name: 'ci-hook', type: 'webhook', url: MASK, headers: { Authorization: MASK } };
const BOT = { name: 'ops-bot', type: 'slack', channel: '#deploys', bot_token: MASK };

let http: ReturnType<typeof mockFetch>;
let stored: { body: Record<string, unknown>; version: number };
/** What the proxy would fingerprint for each secret: a dry run shows `fp:<this>` for it. Change one to say that another admin rotated it. */
let secrets: Record<string, Record<string, string>>;
const printed = () => ((stored.body.event_delivery as { destinations: Array<Record<string, unknown>> }).destinations).map((d) => {
  const of = (field: string) => `fp:${secrets[d.name as string]?.[field] ?? '0000'}`;
  return { ...d, ...(d.url ? { url: of('url') } : {}), ...(d.bot_token ? { bot_token: of('bot_token') } : {}), ...(d.headers ? { headers: Object.fromEntries(Object.keys(d.headers as object).map((h) => [h, of(`headers.${h}`)])) } : {}) };
});
const sectionGet = () => new Response(JSON.stringify(stored.body), { status: 200, headers: { 'content-type': 'application/json', etag: `"v${stored.version}"` } });
/** RFC 7396, as the server merges a section PUT: objects merge, arrays and scalars replace, null removes. */
const mergePatch = (target: unknown, patch: unknown): unknown => {
  if (patch === null || typeof patch !== 'object' || Array.isArray(patch)) return patch;
  const out: Record<string, unknown> = target !== null && typeof target === 'object' && !Array.isArray(target) ? { ...(target as Record<string, unknown>) } : {};
  for (const [k, v] of Object.entries(patch)) {
    if (v === null) delete out[k];
    else out[k] = mergePatch(out[k], v);
  }
  return out;
};
const sectionPut = (req: RecordedRequest) => {
  if (req.headers['if-match'] !== `"v${stored.version}"`) return json({ error: 'advanced section changed' }, 409);
  stored = { body: mergePatch(stored.body, req.body) as Record<string, unknown>, version: stored.version + 1 };
  return new Response(JSON.stringify({ ok: true, warnings: [], requires_restart: false }), { status: 200, headers: { 'content-type': 'application/json', etag: `"v${stored.version}"` } });
};
const outbox = (over: Record<string, unknown> = {}) =>
  json({ rows: [], counts: { pending: 2, in_progress: 0, delivered: 5, failed: 1 }, total: 0, limit: 1, offset: 0, status: null, sort: 'occurred_at', order: 'desc', delivery_enabled: true, delivery_active: true, delivery_state: 'active', ...over });

beforeEach(() => {
  stored = { body: { event_delivery: { enabled: true, destinations: [HOOK, BOT] } }, version: 1 };
  http = mockFetch();
  http.on('GET', ADVANCED, () => sectionGet());
  secrets = {};
  http.on('PUT', ADVANCED, (req) => sectionPut(req));
  http.on('POST', `${ADVANCED}/validate`, () => json({ ok: true, diff: { advanced: { 'event_delivery.destinations': { before: printed(), after: [] } } } }));
  http.on('GET', STORAGE, json({ replication: { enabled: false, rules: [] } }));
  http.on('GET', /\/_\/api\/admin\/event-outbox/, () => outbox());
});

const view = (search = '', navigate = vi.fn()) =>
  renderWithQuery(
    <RouterProvider navigate={vi.fn()}>
      <ToastProvider>
        <DeliveryView search={search} navigate={navigate} onSessionExpired={vi.fn()} />
      </ToastProvider>
    </RouterProvider>,
  );
const openMenu = async (name: string) => {
  await userEvent.setup().click(await screen.findByRole('button', { name: `${name} Menu` }));
  return screen.findByRole('menu');
};
const puts = () => http.callsTo('PUT', ADVANCED);

test('the list shows no stored secret, and says what a receiver gets and that requests are not signed', async () => {
  view();
  expect(await screen.findByText('Webhook with a stored URL')).toBeInTheDocument();
  expect(screen.getByText('Headers Authorization (values hidden)')).toBeInTheDocument();
  expect(screen.getByText('Slack channel #deploys')).toBeInTheDocument();
  expect(document.body.textContent).not.toMatch(/__redacted__/);
  expect(screen.getByText(/2 waiting · 1 failed/)).toBeInTheDocument();
  expect(screen.getByText(/answered with a 2xx status, and a Slack bot token post got "ok": true/)).toBeInTheDocument();
  expect(screen.getByText(/receivers should ignore a repeated event id\. Requests carry no signature/)).toBeInTheDocument();
  expect(screen.getByText(/belong to this proxy instance. Each instance sends the events of the writes it served/)).toBeInTheDocument();
});

test('a failing state shows the server error as text, cut', async () => {
  http.on('GET', /\/_\/api\/admin\/event-outbox/, () => outbox({ delivery_state: 'failing', last_delivery_error: `<b>webhook ops</b>: webhook returned HTTP 500 ${'x'.repeat(400)}` }));
  view();
  const line = await screen.findByText(/^Last error: <b>webhook ops<\/b>: webhook returned HTTP 500/);
  expect(line.textContent?.length).toBeLessThan(330);
  expect(document.querySelector('b')).toBeNull();
  expect(screen.getByText('Delivery is failing')).toBeInTheDocument();
});

test('Edit keeps a stored header out of the form, asks for it again for a new URL, and sends the mask with If-Match', async () => {
  const user = userEvent.setup();
  view();
  await user.click(within(await openMenu('ci-hook')).getByRole('menuitem', { name: 'Edit Destination…' }));
  const dialog = await screen.findByRole('dialog', { name: 'Edit Destination ci-hook' });
  const value = within(dialog).getByLabelText('Authorization');
  expect(value).toHaveValue('');
  expect(value).toHaveAttribute('placeholder', 'Unchanged');
  const url = within(dialog).getByRole('textbox', { name: 'URL' });
  await user.clear(url);
  await user.type(url, 'https://other.example/in');
  expect(within(dialog).getByText(/The URL changed, so the stored value of Authorization does not go to it/)).toBeInTheDocument();
  expect(within(dialog).getByRole('button', { name: 'Save' })).toBeDisabled();
  await user.type(value, 'Bearer other');
  await user.click(within(dialog).getByRole('button', { name: 'Save' }));
  await waitFor(() => expect(puts()).toHaveLength(1));
  expect(puts()[0].headers['if-match']).toBe('"v1"');
  expect(puts()[0].body).toEqual({ event_delivery: { destinations: [{ ...HOOK, url: 'https://other.example/in', headers: { Authorization: 'Bearer other' } }, BOT] } });
});

test('a typed secret is sent once and is not shown after the save', async () => {
  const user = userEvent.setup();
  view();
  await user.click(within(await openMenu('ops-bot')).getByRole('menuitem', { name: 'Edit Destination…' }));
  const dialog = await screen.findByRole('dialog', { name: 'Edit Destination ops-bot' });
  await user.type(within(dialog).getByLabelText('Bot Token'), 'xoxb-new-secret');
  await user.click(within(dialog).getByRole('button', { name: 'Save' }));
  await waitFor(() => expect(puts()).toHaveLength(1));
  expect((puts()[0].body as { event_delivery: { destinations: Array<{ bot_token?: string }> } }).event_delivery.destinations[1].bot_token).toBe('xoxb-new-secret');
  await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
  expect(document.body.textContent).not.toContain('xoxb-new-secret');
});

test('a save after a change elsewhere is refused, keeps the dialog, and writes nothing over it', async () => {
  const user = userEvent.setup();
  view();
  await user.click(within(await openMenu('ci-hook')).getByRole('menuitem', { name: 'Edit Destination…' }));
  const dialog = await screen.findByRole('dialog', { name: 'Edit Destination ci-hook' });
  stored = { body: { event_delivery: { enabled: true, destinations: [{ ...HOOK, events: ['ObjectDeleted'] }, BOT] } }, version: 2 };
  await user.type(within(dialog).getByRole('textbox', { name: 'Prefix' }), 'app/');
  await user.click(within(dialog).getByRole('button', { name: 'Save' }));
  expect(await within(dialog).findByText(/Another admin changed the destination ci-hook after you opened this dialog, so nothing was saved/)).toBeInTheDocument();
  expect((stored.body.event_delivery as { destinations: Array<{ events?: string[] }> }).destinations[0].events).toEqual(['ObjectDeleted']);
});

/** Edit Destination ci-hook, then another admin writes `other` (a new version) before the dialog saves. */
const editThenOther = async (other: Record<string, unknown>, draft: (dialog: HTMLElement, user: ReturnType<typeof userEvent.setup>) => Promise<void>, first: Record<string, unknown> = HOOK) => {
  const user = userEvent.setup();
  stored = { body: { event_delivery: { enabled: true, destinations: [first, BOT] } }, version: 1 };
  view();
  await user.click(within(await openMenu('ci-hook')).getByRole('menuitem', { name: 'Edit Destination…' }));
  const dialog = await screen.findByRole('dialog', { name: 'Edit Destination ci-hook' });
  await waitFor(() => expect(http.callsTo('POST', `${ADVANCED}/validate`)).toHaveLength(1));
  stored = { body: { event_delivery: { enabled: true, destinations: [{ ...first, ...other }, BOT] } }, version: 2 };
  await draft(dialog, user);
  await user.click(within(dialog).getByRole('button', { name: 'Save' }));
  return { user, dialog };
};
const hook = () => (stored.body.event_delivery as { destinations: Array<Record<string, unknown>> }).destinations[0];

test('after a refused save the dialog takes the stored destination as its base, keeps the draft, and the next save adds it to the other admin change', async () => {
  const { user, dialog } = await editThenOther({ events: ['ObjectDeleted'] }, async (d, u) => u.type(within(d).getByRole('textbox', { name: 'Prefix' }), 'app/'));
  expect(await within(dialog).findByText(/Another admin changed the destination ci-hook after you opened this dialog, so nothing was saved\. Their change stays: events\. Your changes are kept/)).toBeInTheDocument();
  expect(within(dialog).getByRole('textbox', { name: 'Prefix' })).toHaveValue('app/');
  await user.click(within(dialog).getByRole('button', { name: 'Save' }));
  await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
  expect(document.body.textContent).not.toMatch(/changed or was removed in the meantime/);
  expect(puts().map((p) => p.headers['if-match'])).toEqual(['"v1"', '"v2"']);
  expect(hook().events).toEqual(['ObjectDeleted']);
  expect((hook().select as { prefix?: string }).prefix).toBe('app/');
});

test('a field that both admins changed asks a tick before the save replaces the other admin value', async () => {
  const { user, dialog } = await editThenOther({ select: { prefix: 'other/' } }, async (d, u) => u.type(within(d).getByRole('textbox', { name: 'Prefix' }), 'app/'));
  expect(await within(dialog).findByText(/You both changed: object filter prefix\. Tick each one that your value must replace/)).toBeInTheDocument();
  const save = within(dialog).getByRole('button', { name: 'Save' });
  expect(save).toBeDisabled();
  await user.click(within(dialog).getByRole('checkbox', { name: 'Replace object filter prefix' }));
  expect(save).toBeEnabled();
  await user.click(save);
  await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
  expect((hook().select as { prefix?: string }).prefix).toBe('app/');
});

test('a secret that another admin changed is named by its fingerprint; an untouched secret goes back as the mask, never as a value', async () => {
  const { user, dialog } = await editThenOther({}, async (d, u) => {
    secrets = { 'ci-hook': { url: '9999' } };
    await u.type(within(d).getByRole('textbox', { name: 'Prefix' }), 'app/');
  });
  expect(await within(dialog).findByText(/Their change stays: URL \(a secret\)/)).toBeInTheDocument();
  expect(dialog.textContent).not.toMatch(/fp:|9999/);
  // The object filter and the receiver are linked: your prefix goes to their URL only after a tick.
  expect(within(dialog).getByRole('button', { name: 'Save' })).toBeDisabled();
  await user.click(within(dialog).getByRole('checkbox', { name: 'Save with their URL (a secret)' }));
  await user.click(within(dialog).getByRole('button', { name: 'Save' }));
  await waitFor(() => expect(puts()).toHaveLength(2));
  expect((puts()[1].body as { event_delivery: { destinations: Array<{ url?: string; headers?: Record<string, string> }> } }).event_delivery.destinations[0]).toMatchObject({ url: MASK, headers: { Authorization: MASK } });
});

test('a typed secret over a secret that another admin changed asks a tick, and says so without a value', async () => {
  const { user, dialog } = await editThenOther({}, async (d, u) => {
    secrets = { 'ci-hook': { url: '9999' } };
    await u.type(within(d).getByLabelText('URL'), 'https://new.example/in');
  }, { name: 'ci-hook', type: 'webhook', url: MASK });
  expect(await within(dialog).findByText(/You both changed: URL \(a secret\)/)).toBeInTheDocument();
  expect(within(dialog).getByRole('button', { name: 'Save' })).toBeDisabled();
  await user.click(within(dialog).getByRole('checkbox', { name: 'Replace URL (a secret)' }));
  await user.click(within(dialog).getByRole('button', { name: 'Save' }));
  await waitFor(() => expect(puts()).toHaveLength(2));
  expect((puts()[1].body as { event_delivery: { destinations: Array<{ url?: string }> } }).event_delivery.destinations[0].url).toBe('https://new.example/in');
});

test('Delete says what is lost; the list goes without it', async () => {
  const user = userEvent.setup();
  view();
  await user.click(within(await openMenu('ci-hook')).getByRole('menuitem', { name: 'Delete Destination…' }));
  const ask = await screen.findByRole('alertdialog', { name: 'Delete Destination ci-hook?' });
  expect(ask).toHaveTextContent('No event goes to ci-hook after this. Events that wait for it now are not sent to it');
  await user.click(within(ask).getByRole('button', { name: 'Delete' }));
  await waitFor(() => expect(puts()).toHaveLength(1));
  expect(puts()[0].body).toEqual({ event_delivery: { destinations: [BOT] } });
});

test('Turn off asks with what happens to the events, then sends only the switch', async () => {
  const user = userEvent.setup();
  view();
  await user.click(await screen.findByRole('switch', { name: /Send Events/ }));
  const ask = await screen.findByRole('alertdialog', { name: 'Turn Delivery Off?' });
  expect(ask).toHaveTextContent(/never tried are deleted from the next check on \(one every 10s\), except those that event-driven replication did not read yet in the last hour\. Events of new writes are not kept/);
  await user.click(within(ask).getByRole('button', { name: 'Turn Off' }));
  await waitFor(() => expect(puts()).toHaveLength(1));
  expect(puts()[0].body).toEqual({ event_delivery: { enabled: false } });
});

test('Allow Local Receivers asks before it opens private addresses', async () => {
  const user = userEvent.setup();
  view();
  await user.click(await screen.findByRole('switch', { name: /Allow Local Receivers/ }));
  const ask = await screen.findByRole('alertdialog', { name: 'Allow Local Receivers?' });
  expect(ask).toHaveTextContent(/private and loopback addresses, and to localhost and names that end in \.internal, \.local or \.localdomain.*Cloud-metadata and link-local addresses stay refused/);
  expect(puts()).toHaveLength(0);
});

test('with no destination, Send Events cannot be turned on', async () => {
  stored = { body: {}, version: 1 };
  view();
  expect(await screen.findByText('No destinations')).toBeInTheDocument();
  expect(screen.getByRole('switch', { name: /Send Events/ })).toBeDisabled();
});

test('Delivery Tuning sends only the changed fields', async () => {
  const user = userEvent.setup();
  view();
  await user.click(await screen.findByRole('button', { name: /Delivery Tuning/ }));
  const dialog = await screen.findByRole('dialog', { name: 'Delivery Tuning' });
  const attempts = within(dialog).getByRole('textbox', { name: 'Attempts' });
  await user.clear(attempts);
  await user.type(attempts, '3');
  expect(within(dialog).getByText(/An event that failed 3 or more times fails for good at its next failure/)).toBeInTheDocument();
  await user.click(within(dialog).getByRole('button', { name: 'Save' }));
  await waitFor(() => expect(puts()).toHaveLength(1));
  expect(puts()[0].body).toEqual({ event_delivery: { max_attempts: 3 } });
});

test('two presses of Save send one write', async () => {
  const user = userEvent.setup();
  let release = () => {};
  http.on('PUT', ADVANCED, (req) => () => new Promise<Response>((resolve) => { release = () => resolve(sectionPut(req)); }));
  view();
  await user.click(await screen.findByRole('button', { name: /Delivery Tuning/ }));
  const dialog = await screen.findByRole('dialog', { name: 'Delivery Tuning' });
  const attempts = within(dialog).getByRole('textbox', { name: 'Attempts' });
  await user.clear(attempts);
  await user.type(attempts, '3');
  const save = within(dialog).getByRole('button', { name: 'Save' });
  fireEvent.click(save);
  fireEvent.click(save);
  await waitFor(() => expect(puts()).toHaveLength(1));
  release();
  await waitFor(() => expect(screen.queryByRole('dialog')).not.toBeInTheDocument());
  expect(puts()).toHaveLength(1);
});

const tuneAttempts = async (user: ReturnType<typeof userEvent.setup>, value: string) => {
  const dialog = await screen.findByRole('dialog', { name: 'Delivery Tuning' });
  const attempts = within(dialog).getByRole('textbox', { name: 'Attempts' });
  await user.clear(attempts);
  await user.type(attempts, value);
  return dialog;
};
const delivery = () => stored.body.event_delivery as Record<string, unknown>;

test('Tuning after a change elsewhere never sends a field the user did not change, and never the newer version', async () => {
  const user = userEvent.setup();
  view();
  await user.click(await screen.findByRole('button', { name: /Delivery Tuning/ }));
  const dialog = await tuneAttempts(user, '3');
  stored = { body: { event_delivery: { ...delivery(), batch_size: 77 } }, version: 2 };
  await user.click(within(dialog).getByRole('button', { name: 'Save' }));
  expect(await within(dialog).findByText(/The delivery settings changed after you opened Delivery Tuning: in another tab, by another admin or by an earlier save of yours\. Nothing was saved/)).toBeInTheDocument();
  await user.click(within(dialog).getByRole('button', { name: 'Save' }));
  await waitFor(() => expect(puts()).toHaveLength(2));
  expect(puts().map((p) => p.headers['if-match'])).toEqual(['"v1"', '"v1"']);
  expect(puts().map((p) => p.body)).toEqual([{ event_delivery: { max_attempts: 3 } }, { event_delivery: { max_attempts: 3 } }]);
  expect(delivery().batch_size).toBe(77);
});

test('Retry in the toast after a change elsewhere sends the switch with the version read again', async () => {
  const user = userEvent.setup();
  view();
  await screen.findByText('ci-hook');
  stored = { body: { event_delivery: { ...delivery(), batch_size: 77 } }, version: 2 };
  await user.click(screen.getByRole('switch', { name: /Send Events/ }));
  await user.click(within(await screen.findByRole('alertdialog', { name: 'Turn Delivery Off?' })).getByRole('button', { name: 'Turn Off' }));
  await user.click(await screen.findByRole('button', { name: 'Retry' }));
  await waitFor(() => expect(puts()).toHaveLength(2));
  expect(puts()[1].headers['if-match']).toBe('"v2"');
  expect(delivery()).toMatchObject({ enabled: false, batch_size: 77 });
});

test('a field error is tied to its field; a bad header row is marked', async () => {
  const user = userEvent.setup();
  view();
  await user.click(await screen.findByRole('button', { name: 'Add Destination…' }));
  const dialog = await screen.findByRole('dialog', { name: 'Add Destination' });
  const url = within(dialog).getByRole('textbox', { name: 'URL' });
  await user.type(url, 'ftp://x');
  await user.tab();
  const note = document.getElementById(url.getAttribute('aria-describedby') ?? '');
  expect(note).toHaveTextContent('Enter an http:// or https:// URL');
  expect(url).toHaveAttribute('aria-invalid', 'true');
  await user.click(within(dialog).getByRole('button', { name: 'Add Header' }));
  const name = within(dialog).getByRole('textbox', { name: 'Header Name 1' });
  await user.type(name, 'Bad Name');
  expect(name).toHaveAttribute('aria-invalid', 'true');
  expect(document.getElementById(name.getAttribute('aria-describedby') ?? '')).toHaveTextContent(/Header 1: name "Bad Name" is not valid/);
  await user.click(within(dialog).getByRole('button', { name: 'Add Header' }));
  expect(within(dialog).getByRole('textbox', { name: 'Header Name 2' })).toBeInTheDocument();
  expect(within(dialog).getByRole('button', { name: 'Remove Header 2' })).toBeInTheDocument();
});

test('an added header row that has no text shows no error (R16-6)', async () => {
  const user = userEvent.setup();
  view();
  await user.click(await screen.findByRole('button', { name: 'Add Destination…' }));
  const dialog = await screen.findByRole('dialog', { name: 'Add Destination' });
  await user.type(within(dialog).getByRole('textbox', { name: 'URL' }), 'https://hooks.example.com/x');
  await user.tab();
  await user.click(within(dialog).getByRole('button', { name: 'Add Header' }));
  const name = within(dialog).getByRole('textbox', { name: 'Header Name 1' });
  expect(name).not.toHaveAttribute('aria-invalid', 'true');
  expect(dialog.textContent).not.toMatch(/not valid|Header 1:/);
  await user.type(within(dialog).getByLabelText('Header Value 1'), 'secret');
  expect(document.getElementById(name.getAttribute('aria-describedby') ?? '')).toHaveTextContent('Header 1: enter a header name');
});

test('delivery on with no receiver says that nothing is sent', async () => {
  stored = { body: { event_delivery: { enabled: true, destinations: [{ ...HOOK, url: '' }] } }, version: 1 };
  view();
  expect(await screen.findByText('No destination has a receiver, so no event is sent')).toBeInTheDocument();
});

test('Allow Local Receivers cannot go off while a destination needs it, and says which', async () => {
  // The GET masks every URL: the server names the destinations that need the setting.
  stored = { body: { event_delivery: { enabled: true, allow_local: true, destinations: [{ ...HOOK, name: 'lan', url: MASK }, BOT] } }, version: 1 };
  http.on('GET', /\/_\/api\/admin\/event-outbox/, () => outbox({ needs_allow_local: ['lan'] }));
  view();
  expect(await screen.findByText(/lan posts to http:\/\/ or a local address: change or remove it before you turn this off/)).toBeInTheDocument();
  expect(screen.getByRole('switch', { name: /Allow Local Receivers/ })).toBeDisabled();
  expect(puts()).toHaveLength(0);
});

// config_sections.rs refused_webhook_urls: the server names the YAML path, never the URL.
const SLACK_TEXT = 'event_delivery.destinations[ops-slack].url is refused by the outbound-URL policy: plain http is not allowed. This URL works only with event_delivery.allow_local on: change or remove destination \'ops-slack\', or have that setting on';

test('Allow Local off that the server refuses shows the server text, which names the destination', async () => {
  const user = userEvent.setup();
  stored = { body: { event_delivery: { enabled: true, allow_local: true, destinations: [HOOK, { name: 'ops-slack', type: 'slack', url: MASK }] } }, version: 1 };
  http.on('PUT', ADVANCED, json({ ok: false, error: SLACK_TEXT }));
  view();
  await user.click(await screen.findByRole('switch', { name: /Allow Local Receivers/ }));
  expect(await screen.findByText(/change or remove destination 'ops-slack', or have that setting on/)).toBeInTheDocument();
});

const TEST = '/_/api/admin/event-delivery/test';
test('Send Test Event posts the saved name alone, and shows the answer', async () => {
  const user = userEvent.setup();
  http.on('POST', TEST, json({ ok: true }));
  view();
  await user.click(within(await openMenu('ci-hook')).getByRole('menuitem', { name: 'Send Test Event' }));
  expect(await screen.findByText('Destination ci-hook took the test event')).toBeInTheDocument();
  expect(http.callsTo('POST', TEST)[0].body).toEqual({ destination: 'ci-hook' });
  http.on('POST', TEST, json({ ok: false, error: 'webhook ci-hook: webhook returned HTTP 502 Bad Gateway' }));
  await user.click(within(await openMenu('ci-hook')).getByRole('menuitem', { name: 'Send Test Event' }));
  expect(await screen.findByText(/Destination ci-hook did not take the test event: webhook ci-hook: webhook returned HTTP 502/)).toBeInTheDocument();
});

// R38-11: the name of a destination is an identifier; a plain word must not get a capital in the toast.
test('a destination named with a plain lower-case word keeps its case in the test-event answer', async () => {
  const user = userEvent.setup();
  stored = { body: { event_delivery: { enabled: true, destinations: [{ name: 'slackdead', type: 'slack', url: MASK }] } }, version: 1 };
  http.on('POST', TEST, json({ ok: false, error: 'slack slackdead: The host name was not found.' }));
  view();
  await user.click(within(await openMenu('slackdead')).getByRole('menuitem', { name: 'Send Test Event' }));
  expect(await screen.findByText(/Destination slackdead did not take the test event: slack slackdead: The host name was not found/)).toBeInTheDocument();
  expect(screen.queryByText(/Slackdead/)).toBeNull();
});

test('Send Test Event of a destination that another admin removed says so and the row goes (R20 gone class)', async () => {
  const user = userEvent.setup();
  http.on('POST', TEST, () => {
    stored = { body: { event_delivery: { enabled: true, destinations: [BOT] } }, version: 2 };
    return gone('destination');
  });
  view();
  await user.click(within(await openMenu('ci-hook')).getByRole('menuitem', { name: 'Send Test Event' }));
  expect(await screen.findByText('This event destination no longer exists.')).toBeInTheDocument();
  await waitFor(() => expect(screen.queryByRole('button', { name: 'ci-hook Menu' })).toBeNull());
});

test('Turn Off sends the list with the destination off, its secrets masked; an edit keeps it off; Turn On drops the field', async () => {
  const user = userEvent.setup();
  view();
  await user.click(within(await openMenu('ci-hook')).getByRole('menuitem', { name: 'Turn Off…' }));
  const ask = await screen.findByRole('alertdialog', { name: 'Turn ci-hook Off?' });
  expect(within(ask).getByText(/none is kept for it/)).toBeInTheDocument();
  await user.click(within(ask).getByRole('button', { name: 'Turn Off' }));
  await waitFor(() => expect(delivery().destinations).toEqual([{ ...HOOK, enabled: false }, BOT]));
  expect(await screen.findByText('Off: no event goes to it, and none is kept for it')).toBeInTheDocument();

  await user.click(within(await openMenu('ci-hook')).getByRole('menuitem', { name: 'Edit Destination…' }));
  const dialog = await screen.findByRole('dialog', { name: 'Edit Destination ci-hook' });
  await user.type(within(dialog).getByRole('textbox', { name: 'Bucket' }), 'releases');
  await user.click(within(dialog).getByRole('button', { name: 'Save' }));
  await waitFor(() => expect(delivery().destinations).toEqual([{ ...HOOK, enabled: false, select: { bucket: 'releases' } }, BOT]));

  await user.click(within(await openMenu('ci-hook')).getByRole('menuitem', { name: 'Turn On…' }));
  await user.click(within(await screen.findByRole('alertdialog', { name: 'Turn ci-hook On?' })).getByRole('button', { name: 'Turn On' }));
  await waitFor(() => expect(delivery().destinations).toEqual([{ ...HOOK, select: { bucket: 'releases' } }, BOT]));
});

test('a refusal from a list write shows the server text', async () => {
  const user = userEvent.setup();
  http.on('PUT', ADVANCED, json({ error: SLACK_TEXT }, 400));
  view();
  await user.click(within(await openMenu('ci-hook')).getByRole('menuitem', { name: 'Delete Destination…' }));
  const ask = await screen.findByRole('alertdialog', { name: 'Delete Destination ci-hook?' });
  await user.click(within(ask).getByRole('button', { name: 'Delete' }));
  expect(await within(ask).findByText(/destinations\[ops-slack\]\.url is refused/)).toBeInTheDocument();
});

test('the warnings of a saved list write show the server text', async () => {
  const user = userEvent.setup();
  http.on('PUT', ADVANCED, (req) => {
    stored = { body: mergePatch(stored.body, req.body) as Record<string, unknown>, version: stored.version + 1 };
    return json({ ok: true, warnings: [SLACK_TEXT], requires_restart: false });
  });
  view();
  await user.click(within(await openMenu('ci-hook')).getByRole('menuitem', { name: 'Delete Destination…' }));
  await user.click(within(await screen.findByRole('alertdialog', { name: 'Delete Destination ci-hook?' })).getByRole('button', { name: 'Delete' }));
  expect(await screen.findByText(/destinations\[ops-slack\]\.url is refused/)).toBeInTheDocument();
});

test('while a switch saves, the list and the tuning cannot start another write', async () => {
  const user = userEvent.setup();
  let release = () => {};
  const gate = new Promise<void>((r) => (release = r));
  stored = { body: { event_delivery: { enabled: true, allow_local: true, destinations: [HOOK, BOT] } }, version: 1 };
  http.on('PUT', ADVANCED, (req) => () => gate.then(() => sectionPut(req)));
  view();
  await user.click(await screen.findByRole('switch', { name: /Allow Local Receivers/ }));
  await waitFor(() => expect(puts()).toHaveLength(1));
  expect(screen.getByRole('button', { name: 'Add Destination…' })).toBeDisabled();
  expect(screen.getByRole('button', { name: /Delivery Tuning/ })).toBeDisabled();
  expect(screen.getByRole('switch', { name: /Send Events/ })).toBeDisabled();
  await user.click(screen.getByRole('button', { name: 'ci-hook Menu' }));
  const menu = await screen.findByRole('menu');
  expect(within(menu).getByRole('menuitem', { name: 'Edit Destination…' })).toHaveAttribute('aria-disabled', 'true');
  expect(within(menu).getByRole('menuitem', { name: 'Delete Destination…' })).toHaveAttribute('aria-disabled', 'true');
  await user.keyboard('{Escape}');
  release();
  await waitFor(() => expect(screen.getByRole('button', { name: 'Add Destination…' })).toBeEnabled());
  expect(delivery().allow_local).toBe(false);
});

test('a lost answer reads the settings again and says the save may have gone through', async () => {
  const user = userEvent.setup();
  http.on('PUT', ADVANCED, () => () => Promise.reject(new TypeError('Failed to fetch')));
  view();
  await user.click(within(await openMenu('ci-hook')).getByRole('menuitem', { name: 'Delete Destination…' }));
  const ask = await screen.findByRole('alertdialog', { name: 'Delete Destination ci-hook?' });
  const reads = http.callsTo('GET', ADVANCED).length;
  await user.click(within(ask).getByRole('button', { name: 'Delete' }));
  expect(await within(ask).findByText(/The proxy did not answer, so it is not known whether the change was saved\. Look at the settings, then retry if the change is not there/)).toBeInTheDocument();
  expect(http.callsTo('GET', ADVANCED).length).toBeGreaterThan(reads);
});

test('the Attempts and Slack URL captions say what the server does', async () => {
  const user = userEvent.setup();
  view();
  await user.click(await screen.findByRole('button', { name: /Delivery Tuning/ }));
  const tuning = await screen.findByRole('dialog', { name: 'Delivery Tuning' });
  expect(within(tuning).getByText(/While delivery is on, a failed event leaves the Event Log 24h after it failed, or after Keep Delivered Events For when that is longer\. It stays while Prune Batch is 0/)).toBeInTheDocument();
  expect(tuning).not.toHaveTextContent(/A failed event stays in the Event Log/);
  await user.click(within(tuning).getByRole('button', { name: 'Cancel' }));
  await user.click(await screen.findByRole('button', { name: 'Add Destination…' }));
  const add = await screen.findByRole('dialog', { name: 'Add Destination' });
  await user.click(within(add).getByRole('radio', { name: /Slack/ }));
  expect(within(add).getByText(/the config file on the proxy holds it as typed/)).toBeInTheDocument();
  expect(add).not.toHaveTextContent(/stores it masked/);
});

test('Add Destination: the type moves an untouched default name; a typed name stays (R38-10)', async () => {
  const user = userEvent.setup();
  view();
  await user.click(await screen.findByRole('button', { name: 'Add Destination…' }));
  const add = await screen.findByRole('dialog', { name: 'Add Destination' });
  const name = within(add).getByRole('textbox', { name: 'Name' });
  expect(name).toHaveValue('webhook');
  await user.click(within(add).getByRole('radio', { name: /Slack/ }));
  expect(name).toHaveValue('slack');
  await user.click(within(add).getByRole('radio', { name: /Webhook/ }));
  expect(name).toHaveValue('webhook');
  await user.clear(name);
  await user.type(name, 'release-alerts');
  await user.click(within(add).getByRole('radio', { name: /Slack/ }));
  expect(name).toHaveValue('release-alerts');
});

test('an Add whose name another admin took in the meantime says so and keeps the dialog', async () => {
  const user = userEvent.setup();
  view();
  await user.click(await screen.findByRole('button', { name: 'Add Destination…' }));
  const dialog = await screen.findByRole('dialog', { name: 'Add Destination' });
  expect(within(dialog).getByRole('textbox', { name: 'Name' })).toHaveValue('webhook');
  await user.type(within(dialog).getByRole('textbox', { name: 'URL' }), 'https://b.example/in');
  stored = { body: { event_delivery: { ...delivery(), destinations: [HOOK, BOT, { name: 'webhook', type: 'webhook', url: 'https://c.example/' }] } }, version: 2 };
  await user.click(within(dialog).getByRole('button', { name: 'Add Destination' }));
  expect(await within(dialog).findByText(/The delivery settings changed in another tab, by another admin or by an earlier save of yours, so nothing was saved/)).toBeInTheDocument();
  expect(await within(dialog).findByText('Another destination has this name')).toBeInTheDocument();
  expect(within(dialog).getByRole('button', { name: 'Add Destination' })).toBeDisabled();
  expect(puts()).toHaveLength(1);
});

test('a Slack destination shows the sample message and the setup steps of its way of posting', async () => {
  const user = userEvent.setup();
  view();
  await user.click(await screen.findByRole('button', { name: 'Add Destination…' }));
  const add = await screen.findByRole('dialog', { name: 'Add Destination' });
  await user.click(within(add).getByRole('radio', { name: /Slack/ }));
  await user.type(within(add).getByRole('textbox', { name: 'Sender Name' }), 'Release bot');
  expect(within(add).getByText('What Lands in the Channel')).toBeInTheDocument();
  expect(within(add).getByText('Release bot')).toBeInTheDocument();
  await user.click(within(add).getByRole('button', { name: 'Setup Steps' }));
  expect(within(add).getByText('Add a webhook to a channel')).toBeInTheDocument();
  expect(within(add).queryByText('Add bot token scopes')).toBeNull();
  await user.click(within(add).getByRole('radio', { name: /Bot token/ }));
  expect(within(add).getByText('Add bot token scopes')).toBeInTheDocument();
  expect(within(add).getByRole('button', { name: 'Copy chat:write.public' })).toBeInTheDocument();
  expect(within(add).getByRole('link', { name: /Open the Slack App Builder/ }).getAttribute('href')).toBe('https://api.slack.com/apps?new_app=1');
});

test('R18-2: the filter keeps the destinations that match, by name or channel, never by URL', async () => {
  view('?q=ops');
  expect(await screen.findByRole('button', { name: 'ops-bot Menu' })).toBeInTheDocument();
  expect(screen.queryByRole('button', { name: 'ci-hook Menu' })).toBeNull();
});

test('R18-2: a filter that matches no destination says so and clears', async () => {
  const navigate = vi.fn();
  view('?q=nothing', navigate);
  expect(await screen.findByText(/No destination name, kind, channel, bucket or prefix contains “nothing”/)).toBeInTheDocument();
  await userEvent.setup().click(screen.getByRole('button', { name: 'Clear Filter' }));
  expect(navigate).toHaveBeenCalledWith(expect.not.stringContaining('q='), { replace: true });
});

test('a secret rotated after the refusal read its prints is not overwritten by a typed value without a tick', async () => {
  let probes = 0;
  http.on('POST', `${ADVANCED}/validate`, () => {
    const res = json({ ok: true, diff: { advanced: { 'event_delivery.destinations': { before: printed(), after: [] } } } });
    // The probe of the refusal (2nd dry run) answers; then admin C rotates the URL before the page reads again.
    if (++probes === 2) {
      secrets = { 'ci-hook': { url: '9999' } };
      stored = { body: stored.body, version: stored.version + 1 };
    }
    return res;
  });
  const { user, dialog } = await editThenOther({ events: ['ObjectDeleted'] }, async (d, u) => {
    await u.type(within(d).getByLabelText('URL'), 'https://new.example/in');
  }, { name: 'ci-hook', type: 'webhook', url: MASK });
  // Their events and your URL are one link: their events stay, named, and wait for a tick.
  expect(await within(dialog).findByText(/Their change stays: events/)).toBeInTheDocument();
  expect(dialog.textContent).not.toMatch(/You both changed: [^.]*Events/);
  for (const box of within(dialog).getAllByRole('checkbox', { name: /^(Replace|Save with their) / })) await user.click(box);
  await user.click(within(dialog).getByRole('button', { name: 'Save' }));
  await new Promise((r) => setTimeout(r, 300));
  // Invariant: C's URL rotation is named and needs a tick, so the typed URL is not stored yet.
  expect(hook().url).not.toBe('https://new.example/in');
});

test('a refusal whose fresh read fails leaves no base: Save waits, Read Again rebases and keeps the draft', async () => {
  let down = false;
  http.on('GET', ADVANCED, () => (down ? json({ error: 'down' }, 500) : sectionGet()));
  const { user, dialog } = await editThenOther({ events: ['ObjectDeleted'] }, async (d, u) => {
    await u.type(within(d).getByRole('textbox', { name: 'Prefix' }), 'app/');
    down = true;
  });
  expect(await within(dialog).findByText(/did not load\. Your changes are kept: select Read Again/)).toBeInTheDocument();
  expect(within(dialog).getByRole('button', { name: 'Save' })).toBeDisabled();
  down = false;
  await user.click(within(dialog).getByRole('button', { name: 'Read Again' }));
  expect(await within(dialog).findByText(/Their change stays: events/)).toBeInTheDocument();
  expect(within(dialog).getByRole('textbox', { name: 'Prefix' })).toHaveValue('app/');
  await user.click(within(dialog).getByRole('button', { name: 'Save' }));
  await waitFor(() => expect((hook().select as { prefix?: string }).prefix).toBe('app/'));
  expect(hook().events).toEqual(['ObjectDeleted']);
  expect(puts().map((p) => p.headers['if-match'])).toEqual(['"v1"', '"v2"']);
});

test('after a rebase the effect note describes the merged destination that the save writes', async () => {
  const { dialog } = await editThenOther({ events: ['ObjectDeleted'] }, async (d, u) => u.type(within(d).getByRole('textbox', { name: 'Prefix' }), 'app/'));
  expect(await within(dialog).findByText(/Their change stays: events/)).toBeInTheDocument();
  expect(within(dialog).getByText(/From now it gets events of kind object deleted for objects under app\//)).toBeInTheDocument();
});


test('a refusal that lands after Cancel does not open the dialog again', async () => {
  const user = userEvent.setup();
  let release = () => {};
  const gate = new Promise<void>((r) => (release = r));
  http.on('PUT', ADVANCED, (req) => () => gate.then(() => sectionPut(req)));
  view();
  await user.click(within(await openMenu('ci-hook')).getByRole('menuitem', { name: 'Edit Destination…' }));
  const dialog = await screen.findByRole('dialog', { name: 'Edit Destination ci-hook' });
  await waitFor(() => expect(http.callsTo('POST', `${ADVANCED}/validate`)).toHaveLength(1));
  stored = { body: { event_delivery: { enabled: true, destinations: [{ ...HOOK, events: ['ObjectDeleted'] }, BOT] } }, version: 2 };
  await user.type(within(dialog).getByRole('textbox', { name: 'Prefix' }), 'app/');
  await user.click(within(dialog).getByRole('button', { name: 'Save' }));
  await waitFor(() => expect(puts()).toHaveLength(1));
  await user.click(within(dialog).getByRole('button', { name: 'Cancel' }));
  const discard = screen.queryByRole('button', { name: /Discard/ });
  if (discard) await user.click(discard);
  await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
  release();
  await new Promise((r) => setTimeout(r, 400));
  // Invariant: a dialog the user closed stays closed.
  expect(screen.queryByRole('dialog')).toBeNull();
});

test('Read Again that answers after Cancel does not open the dialog again', async () => {
  let down = false;
  const waiting: Array<() => void> = [];
  const release = () => waiting.splice(0).forEach((f) => f());
  let gated = false;
  // A Promise reply holds the GET until release(): the read answers after Cancel.
  http.on('GET', ADVANCED, () => (down ? json({ error: 'down' }, 500) : gated ? new Promise<Response>((r) => { waiting.push(() => r(sectionGet())); }) : sectionGet()));
  const { user, dialog } = await editThenOther({ events: ['ObjectDeleted'] }, async (d, u) => {
    await u.type(within(d).getByRole('textbox', { name: 'Prefix' }), 'app/');
    down = true;
  });
  expect(await within(dialog).findByText(/select Read Again/)).toBeInTheDocument();
  down = false;
  gated = true;
  await user.click(within(dialog).getByRole('button', { name: 'Read Again' }));
  await waitFor(() => expect(waiting.length).toBeGreaterThan(0));
  await user.click(within(dialog).getByRole('button', { name: 'Cancel' }));
  const discard = screen.queryByRole('button', { name: /Discard/ });
  if (discard) await user.click(discard);
  await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
  gated = false;
  release();
  await new Promise((r) => setTimeout(r, 400));
  expect(screen.queryByRole('dialog')).toBeNull();
});

// R51-1: a confirm press holds the destination it shows; a refusal holds the stored one, names the change, and the next press sends it.
const OFF_HOOK = { ...HOOK, enabled: false, select: { bucket: 'nb2', prefix: 'mine/' } };
const otherAdmin = (destinations: unknown[]) => {
  stored = { body: { event_delivery: { enabled: true, destinations } }, version: stored.version + 1 };
};

test('R51-1: Turn On after another admin changed the scope names it, shows their scope, waits for a tick, then one press writes with the new version', async () => {
  stored = { body: { event_delivery: { enabled: true, destinations: [OFF_HOOK, BOT] } }, version: 1 };
  const user = userEvent.setup();
  view();
  await user.click(within(await openMenu('ci-hook')).getByRole('menuitem', { name: 'Turn On…' }));
  const ask = await screen.findByRole('alertdialog', { name: 'Turn ci-hook On?' });
  expect(ask).toHaveTextContent('objects in nb2/mine/');
  otherAdmin([{ ...OFF_HOOK, select: { bucket: 'nb2', prefix: 'other/' } }, BOT]);
  await user.click(within(ask).getByRole('button', { name: 'Turn On' }));
  expect(await within(ask).findByText(/Another admin changed the destination ci-hook \(object filter prefix\) after this dialog opened, so nothing was saved/)).toBeInTheDocument();
  expect(ask).toHaveTextContent('objects in nb2/other/');
  expect(ask).not.toHaveTextContent('nb2/mine/');
  expect(within(ask).getByRole('button', { name: 'Turn On' })).toBeDisabled();
  await user.click(within(ask).getByRole('checkbox', { name: 'Turn On with their object filter prefix' }));
  await user.click(within(ask).getByRole('button', { name: 'Turn On' }));
  await waitFor(() => expect(screen.queryByRole('alertdialog')).toBeNull());
  expect(puts().map((p) => p.headers['if-match'])).toEqual(['"v1"', '"v2"']);
  expect(delivery().destinations).toEqual([{ ...HOOK, select: { bucket: 'nb2', prefix: 'other/' } }, BOT]);
});

test('R51-1 (S50-1): Turn On while another admin moved the receiver URL names it by its fingerprint and needs a tick', async () => {
  stored = { body: { event_delivery: { enabled: true, destinations: [OFF_HOOK, BOT] } }, version: 1 };
  const user = userEvent.setup();
  view();
  await user.click(within(await openMenu('ci-hook')).getByRole('menuitem', { name: 'Turn On…' }));
  const ask = await screen.findByRole('alertdialog', { name: 'Turn ci-hook On?' });
  // The other admin's URL is a secret: the read shows the same mask, only its fingerprint moves.
  await waitFor(() => expect(http.callsTo('POST', `${ADVANCED}/validate`).length).toBeGreaterThan(0));
  secrets = { 'ci-hook': { url: '9999' } };
  otherAdmin([OFF_HOOK, BOT]);
  await user.click(within(ask).getByRole('button', { name: 'Turn On' }));
  expect(await within(ask).findByText(/Another admin changed the destination ci-hook \(URL \(a secret\)\)/)).toBeInTheDocument();
  expect(ask.textContent).not.toMatch(/fp:|9999/);
  expect(within(ask).getByRole('button', { name: 'Turn On' })).toBeDisabled();
  expect(puts()).toHaveLength(1);
  await user.click(within(ask).getByRole('checkbox', { name: 'Turn On with their URL (a secret)' }));
  await user.click(within(ask).getByRole('button', { name: 'Turn On' }));
  await waitFor(() => expect(puts()).toHaveLength(2));
  expect(puts()[1].headers['if-match']).toBe('"v2"');
  expect((delivery().destinations as Array<Record<string, unknown>>)[0]).toEqual({ ...HOOK, select: OFF_HOOK.select });
});

test('R51-1: Turn Off and Delete refused for a change elsewhere stay open, and the next press sends the new version (no tick)', async () => {
  const user = userEvent.setup();
  view();
  await user.click(within(await openMenu('ci-hook')).getByRole('menuitem', { name: 'Turn Off…' }));
  const off = await screen.findByRole('alertdialog', { name: 'Turn ci-hook Off?' });
  otherAdmin([HOOK, { ...BOT, channel: '#ops' }]);
  await user.click(within(off).getByRole('button', { name: 'Turn Off' }));
  expect(await within(off).findByText(/The delivery settings changed .*The dialog shows the stored destination now: press again/)).toBeInTheDocument();
  await user.click(within(off).getByRole('button', { name: 'Turn Off' }));
  await waitFor(() => expect(screen.queryByRole('alertdialog')).toBeNull());
  expect(puts().map((p) => p.headers['if-match'])).toEqual(['"v1"', '"v2"']);

  await user.click(within(await openMenu('ops-bot')).getByRole('menuitem', { name: 'Delete Destination…' }));
  const del = await screen.findByRole('alertdialog', { name: 'Delete Destination ops-bot?' });
  otherAdmin([{ ...HOOK, enabled: false }, { ...BOT, channel: '#all' }]);
  await user.click(within(del).getByRole('button', { name: 'Delete' }));
  expect(await within(del).findByText(/Another admin changed the destination ops-bot \(channel\)/)).toBeInTheDocument();
  await user.click(within(del).getByRole('button', { name: 'Delete' }));
  await waitFor(() => expect(delivery().destinations).toEqual([{ ...HOOK, enabled: false }]));
});

test('R51-1: a background refetch between open and press never changes what the press sends', async () => {
  stored = { body: { event_delivery: { enabled: true, destinations: [OFF_HOOK, BOT] } }, version: 1 };
  const user = userEvent.setup();
  const { client } = view();
  await user.click(within(await openMenu('ci-hook')).getByRole('menuitem', { name: 'Turn On…' }));
  const ask = await screen.findByRole('alertdialog', { name: 'Turn ci-hook On?' });
  await waitFor(() => expect(http.callsTo('POST', `${ADVANCED}/validate`).length).toBeGreaterThan(0));
  secrets = { 'ci-hook': { url: '9999' } };
  otherAdmin([OFF_HOOK, BOT]);
  const gets = http.callsTo('GET', ADVANCED).length;
  await client.invalidateQueries();
  await waitFor(() => expect(http.callsTo('GET', ADVANCED).length).toBeGreaterThan(gets));
  await user.click(within(ask).getByRole('button', { name: 'Turn On' }));
  expect(await within(ask).findByRole('checkbox', { name: 'Turn On with their URL (a secret)' })).toBeInTheDocument();
  expect(puts().map((p) => p.headers['if-match'])).toEqual(['"v1"']);
  expect(within(ask).getByRole('button', { name: 'Turn On' })).toBeDisabled();
});

test('R51-1: with no fingerprints, any refusal of Turn On asks a tick for each secret', async () => {
  stored = { body: { event_delivery: { enabled: true, destinations: [OFF_HOOK, BOT] } }, version: 1 };
  http.on('POST', `${ADVANCED}/validate`, () => json({ error: 'no' }, 500));
  const user = userEvent.setup();
  view();
  await user.click(within(await openMenu('ci-hook')).getByRole('menuitem', { name: 'Turn On…' }));
  const ask = await screen.findByRole('alertdialog', { name: 'Turn ci-hook On?' });
  otherAdmin([OFF_HOOK, { ...BOT, channel: '#x' }]);
  await user.click(within(ask).getByRole('button', { name: 'Turn On' }));
  expect(await within(ask).findByRole('checkbox', { name: 'Turn On with their URL (a secret)' })).toBeInTheDocument();
  expect(within(ask).getByRole('button', { name: 'Turn On' })).toBeDisabled();
});

test('R56-1 Edit Destination: a destination that the other admin removed closes the dialog, names the removal and reads the section again', async () => {
  const user = userEvent.setup();
  view();
  await user.click(within(await openMenu('ci-hook')).getByRole('menuitem', { name: 'Edit Destination…' }));
  const dialog = await screen.findByRole('dialog', { name: 'Edit Destination ci-hook' });
  stored = { body: { event_delivery: { enabled: true, destinations: [BOT] } }, version: 2 };
  const reads = () => http.callsTo('GET', ADVANCED).length;
  const before = reads();
  await user.click(within(dialog).getByRole('button', { name: 'Save' }));
  expect(await screen.findByText('The destination ci-hook was removed by another admin, so nothing was saved')).toBeInTheDocument();
  await waitFor(() => expect(screen.queryByRole('dialog', { name: 'Edit Destination ci-hook' })).toBeNull());
  await waitFor(() => expect(reads()).toBeGreaterThan(before));
});
