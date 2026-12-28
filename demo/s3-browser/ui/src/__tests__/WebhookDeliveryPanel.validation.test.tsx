/**
 * The Event delivery page: the number fields keep a typo and say what is
 * wrong (UX harvest D9), a bad URL is named under its field (D10), and a new
 * destination is sent as one entry of the whole `destinations` list.
 */
import { screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import WebhookDeliveryPanel from '../components/WebhookDeliveryPanel';
import { gone, json, mockFetch, versioned } from '../test/fetchMock';
import { renderWithQuery } from '../test/render';

const SECTION = '/_/api/admin/config/section/advanced';
let http: ReturnType<typeof mockFetch>;
beforeEach(() => {
  http = mockFetch()
    .on(
      'GET',
      SECTION,
      versioned({
        event_delivery: {
          enabled: true,
          destinations: [
            { name: 'audit', type: 'webhook', url: 'https://hooks.example.com/a', headers: { authorization: '__redacted__' } },
          ],
        },
      }),
    )
    .on('GET', '/_/api/admin/config', json({ env_overrides: [] }))
    .on('GET', '/_/api/admin/event-outbox', json({ error: 'off' }, 500));
});
afterEach(() => vi.unstubAllGlobals());

test('a max attempts of -1 stays as typed, with an error the bar counts', async () => {
  const user = userEvent.setup();
  renderWithQuery(<WebhookDeliveryPanel />);
  await user.click(await screen.findByText('Delivery tuning'));
  const field = screen.getByRole('textbox', { name: 'Max attempts' });
  await user.clear(field);
  await user.type(field, '-1');
  await user.tab();
  expect(field).toHaveValue('-1');
  expect(field).toHaveAttribute('aria-invalid', 'true');
  expect(screen.getByText('Enter a whole number of 1 or more.')).toBeInTheDocument();
  expect(screen.getByText('1 issue to fix')).toBeInTheDocument();
});

test('a duration above its most, or below its least, says so under the field', async () => {
  const user = userEvent.setup();
  renderWithQuery(<WebhookDeliveryPanel />);
  await user.click(await screen.findByText('Delivery tuning'));
  const retention = screen.getByRole('textbox', { name: 'Delivered retention' });
  await user.clear(retention);
  await user.type(retention, '99999999999y');
  await user.tab();
  expect(retention).toHaveAttribute('aria-invalid', 'true');
  expect(screen.getByText('Enter 3650d or less.')).toBeInTheDocument();
  const tick = screen.getByRole('textbox', { name: 'Tick interval' });
  await user.clear(tick);
  await user.type(tick, '0s');
  await user.tab();
  expect(tick).toHaveAttribute('aria-invalid', 'true');
  expect(screen.getByText('Enter 1s or more.')).toBeInTheDocument();
});

test('a bad endpoint URL is named under its field', async () => {
  const user = userEvent.setup();
  renderWithQuery(<WebhookDeliveryPanel />);
  const url = await screen.findByRole('textbox', { name: 'Endpoint URL' });
  await user.clear(url);
  await user.type(url, 'not a url');
  await user.tab();
  const destination = screen.getByRole('region', { name: 'Destination audit' });
  expect(within(destination).getByText('Enter a full URL that starts with https://.')).toBeInTheDocument();
});

test('a Slack destination with a bot token is sent with the saved destination, its mask untouched', async () => {
  const user = userEvent.setup();
  http.on('POST', `${SECTION}/validate`, json({ ok: true, diff: { advanced: { event_delivery: { before: 'one destination', after: 'two destinations' } } } }));
  http.on('PUT', SECTION, json({ ok: true }));
  renderWithQuery(<WebhookDeliveryPanel />);
  await user.click(await screen.findByRole('button', { name: /Add destination/ }));
  const added = screen.getByRole('region', { name: 'Destination webhook' });
  await user.click(within(added).getByRole('radio', { name: 'Slack' }).closest('label')!);
  const name = within(added).getByRole('textbox', { name: 'Destination name' });
  await user.clear(name);
  await user.type(name, 'ops');
  const slack = screen.getByRole('region', { name: 'Destination ops' });
  await user.click(within(slack).getByRole('radio', { name: 'Bot token' }).closest('label')!);
  await user.type(within(slack).getByPlaceholderText('xoxb-…'), 'xoxb-1');
  await user.type(within(slack).getByRole('textbox', { name: 'Channel' }), '#ops');
  await user.click(within(slack).getByRole('checkbox', { name: 'ObjectDeleted' }));
  await user.click(screen.getByRole('button', { name: /Review & apply/ }));
  await user.click(await screen.findByRole('button', { name: 'Apply and persist changes' }));
  await waitFor(() => expect(http.callsTo('PUT', SECTION)).toHaveLength(1));
  const body = http.callsTo('PUT', SECTION)[0].body as { event_delivery: { destinations: unknown } };
  expect(body.event_delivery.destinations).toEqual([
    { name: 'audit', type: 'webhook', url: 'https://hooks.example.com/a', headers: { authorization: '__redacted__' } },
    { name: 'ops', type: 'slack', channel: '#ops', bot_token: 'xoxb-1', events: ['ObjectDeleted'] },
  ]);
});

test('a destination turned off is saved as off; the test button waits for the save and sends the name', async () => {
  const user = userEvent.setup();
  http.on('POST', `${SECTION}/validate`, json({ ok: true, diff: {} }));
  http.on('POST', '/_/api/admin/event-delivery/test', json({ ok: true }));
  renderWithQuery(<WebhookDeliveryPanel />);
  const card = await screen.findByRole('region', { name: 'Destination audit' });
  await user.click(within(card).getByRole('button', { name: /Send test event/ }));
  await waitFor(() => expect(http.callsTo('POST', '/_/api/admin/event-delivery/test')[0].body).toEqual({ destination: 'audit' }));
  await user.click(within(card).getByRole('switch', { name: 'Destination enabled' }));
  expect(within(card).getByRole('button', { name: /Send test event/ })).toBeDisabled();
  await user.click(screen.getByRole('button', { name: /Review & apply/ }));
  await waitFor(() => expect(http.callsTo('POST', `${SECTION}/validate`)).toHaveLength(1));
  const sent = http.callsTo('POST', `${SECTION}/validate`)[0].body as { event_delivery: { destinations: unknown[] } };
  expect(sent.event_delivery.destinations[0]).toMatchObject({ name: 'audit', enabled: false });
});

test('Send test event of a destination that another admin removed says so (R20 gone class)', async () => {
  const user = userEvent.setup();
  http.on('POST', '/_/api/admin/event-delivery/test', gone('destination'));
  renderWithQuery(<WebhookDeliveryPanel />);
  const card = await screen.findByRole('region', { name: 'Destination audit' });
  await user.click(within(card).getByRole('button', { name: /Send test event/ }));
  expect(await screen.findByText('This event destination no longer exists.')).toBeInTheDocument();
});

test('R17-L: an empty duration says so under the field, and the help of Allow local names no config key', async () => {
  const user = userEvent.setup();
  renderWithQuery(<WebhookDeliveryPanel />);
  await user.click(await screen.findByText('Delivery tuning'));
  const tick = screen.getByRole('textbox', { name: 'Tick interval' });
  await user.clear(tick);
  await user.tab();
  expect(tick).toHaveAttribute('aria-invalid', 'true');
  expect(screen.getByText(/^Enter a duration\./)).toBeInTheDocument();
  expect(document.body.textContent).not.toMatch(/like a backend/);
});

test('R18-2: the filter keeps the destinations that match and says when none does', async () => {
  http.on('GET', SECTION, versioned({ event_delivery: { enabled: true, destinations: [
    { name: 'audit', type: 'webhook', url: '__redacted__' },
    { name: 'ops-chat', type: 'slack', channel: '#ops', bot_token: '__redacted__' },
  ] } }));
  const user = userEvent.setup();
  renderWithQuery(<WebhookDeliveryPanel />);
  const filter = await screen.findByRole('textbox', { name: 'Filter destinations' });
  await user.type(filter, 'ops');
  await waitFor(() => expect(screen.queryByDisplayValue('audit')).toBeNull());
  expect(screen.getByDisplayValue('ops-chat')).toBeInTheDocument();
  await user.clear(filter);
  await user.type(filter, 'zzz');
  expect(await screen.findByText(/No destination matches “zzz”/)).toBeInTheDocument();
});

test('R30-11: a new destination shows no "needs a URL" until Apply is tried', async () => {
  const user = userEvent.setup();
  renderWithQuery(<WebhookDeliveryPanel />);
  await user.click(await screen.findByRole('button', { name: /Add destination/ }));
  expect(screen.queryByText(/needs a URL/)).toBeNull();
  await user.click(await screen.findByRole('button', { name: /Review & apply/ }));
  expect(await screen.findByText(/needs a URL/)).toBeInTheDocument();
});
