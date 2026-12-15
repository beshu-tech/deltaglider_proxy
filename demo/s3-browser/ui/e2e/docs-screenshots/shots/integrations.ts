/**
 * Integrations shots: Event delivery and the Event log (docs:
 * how-to/send-event-notifications).
 *
 * Only the last shot changes the proxy: it turns delivery on towards a
 * receiver that refuses the connection, so the Event log has a failed row to
 * requeue. Keep it last, here and in the capture order.
 */
import { PutObjectCommand, S3Client } from '@aws-sdk/client-s3';
import type { Locator, Page } from '@playwright/test';
import type { Shot } from '../shot';
import { BASE } from '../seed';

const ROUTE = '/_/admin/integrations/event-delivery';

async function blur(page: Page): Promise<void> {
  await page.evaluate(() => (document.activeElement as HTMLElement | null)?.blur());
  await page.mouse.move(1, 1);
}

/** Delivery on, and one new destination with this name and type. */
async function addDestination(page: Page, name: string, type: 'Webhook' | 'Slack'): Promise<Locator> {
  await page.getByRole('switch', { name: 'Enable delivery' }).click();
  await page.getByRole('button', { name: /Add destination/ }).click();
  const card = page.getByRole('region', { name: /^Destination / }).last();
  await card.getByRole('textbox', { name: 'Destination name' }).fill(name);
  if (type === 'Slack') await card.locator('label.ant-radio-button-wrapper', { hasText: /^Slack$/ }).click();
  return page.getByRole('region', { name: `Destination ${name}` });
}

/** A webhook destination with a bearer header. */
async function fillWebhook(page: Page): Promise<void> {
  const card = await addDestination(page, 'events', 'Webhook');
  await card.getByRole('textbox', { name: 'Endpoint URL' }).fill('https://events.acme.example/deltaglider');
  await card.getByRole('button', { name: /Add header/ }).click();
  await card.getByRole('textbox', { name: 'Header name' }).fill('Authorization');
  await card.getByLabel('Header value').fill('Bearer events-token');
  await blur(page);
  await page.getByRole('button', { name: 'Review & apply' }).waitFor();
}

/** A Slack destination in the given connection mode. */
async function slack(page: Page, mode: 'webhook' | 'bot'): Promise<void> {
  const card = await addDestination(page, mode === 'webhook' ? 'releases-chat' : 'ops', 'Slack');
  if (mode === 'webhook') {
    await card.getByPlaceholder('https://hooks.slack.com/services/T000/B000/xxxx').fill('https://hooks.slack.com/services/T000/B000/XXXX');
  } else {
    await card.locator('label.ant-radio-button-wrapper', { hasText: /^Bot token$/ }).click();
    await card.getByPlaceholder('xoxb-…').fill('xoxb-0000-0000-docs');
    await card.getByPlaceholder('#deploys or C0123ABC').fill('#ops');
  }
  await blur(page);
}

/** The Requeue button of a row; its icon adds "sync" to the accessible name. */
const requeue = (page: Page) => page.getByRole('button', { name: /^(sync )?Requeue$/ });

export const INTEGRATIONS_SHOTS: Shot[] = [
  {
    id: 'events-enable',
    route: ROUTE,
    alt: 'The Event delivery page with delivery off; callout 2 marks the Enable delivery switch, and no destination is configured yet.',
    // Cropped to the settings and the empty destination list: the folder of screenshots has a size budget.
    clip: { union: [{ role: 'switch', name: 'Enable delivery' }, { role: 'button', name: /Add destination/ }] },
    clipPadding: 48,
    annotations: [{ target: { role: 'switch', name: 'Enable delivery' }, kind: 'box', label: '2', side: 'right' }],
  },
  {
    id: 'events-endpoint',
    route: ROUTE,
    // The name field and the headers do not fit on the default screen.
    viewport: { width: 1040, height: 1100 },
    alt: 'A webhook destination named events holds a URL and an Authorization header; callout 3 marks the name, callout 4 marks the URL, and callout 5 marks the header.',
    setup: async (page) => {
      await fillWebhook(page);
      await page.getByRole('textbox', { name: 'Endpoint URL' }).evaluate((el) => el.scrollIntoView({ block: 'center' }));
    },
    clip: { union: [{ role: 'textbox', name: 'Destination name' }, { role: 'button', name: /Add header/ }, { label: 'Header value' }] },
    clipPadding: 72,
    annotations: [
      { target: { role: 'textbox', name: 'Destination name' }, kind: 'box', label: '3', side: 'right' },
      { target: { role: 'textbox', name: 'Endpoint URL' }, kind: 'box', label: '4', side: 'right' },
      { target: { union: [{ role: 'textbox', name: 'Header name' }, { label: 'Header value' }] }, kind: 'box', label: '5', side: 'right' },
    ],
  },
  {
    id: 'events-apply',
    route: ROUTE,
    alt: 'The review dialog shows the event_delivery change with the new destination and its masked header; the arrow points at Apply and Persist.',
    // The dialog is taller than the default screen.
    viewport: { width: 1040, height: 1300 },
    setup: async (page) => {
      await fillWebhook(page);
      // dispatchEvent, not click: a click scrolls the page behind the dialog.
      await page.getByRole('button', { name: 'Review & apply' }).dispatchEvent('click');
      await page.getByTestId('apply-dialog-confirm').waitFor();
      await blur(page);
    },
    clip: { role: 'dialog' },
    clipPadding: 110, // room for the arrow under the dialog
    annotations: [{ target: { testId: 'apply-dialog-confirm' }, kind: 'arrow', side: 'bottom' }],
  },
  {
    id: 'events-slack-webhook',
    route: ROUTE,
    alt: 'A Slack destination with an Incoming Webhook; callout 1 marks Slack in Type, callout 2 marks How to connect, and callout 3 marks the Incoming Webhook URL.',
    setup: async (page) => {
      await slack(page, 'webhook');
      await page.getByRole('textbox', { name: 'Destination name' }).evaluate((el) => el.scrollIntoView({ block: 'start' }));
    },
    viewport: { width: 1040, height: 1000 },
    clip: { union: [{ role: 'textbox', name: 'Destination name' }, { placeholder: ':package:' }, { text: 'Live preview: what lands in the channel' }] },
    clipPadding: 56,
    annotations: [
      { target: { css: 'label.ant-radio-button-wrapper:has-text("Slack")' }, kind: 'box', label: '1', side: 'right' },
      { target: { text: 'How to connect', exact: true }, kind: 'callout', label: '2', side: 'right' },
      { target: { label: 'Incoming Webhook URL' }, kind: 'box', label: '3', side: 'right' },
    ],
  },
  {
    id: 'events-slack-bot',
    route: ROUTE,
    alt: 'A Slack destination with a bot token; callout 1 marks Bot token in How to connect, callout 2 marks the Bot token field, and callout 3 marks the Channel field.',
    setup: async (page) => {
      await slack(page, 'bot');
      await page.getByPlaceholder('#deploys or C0123ABC').evaluate((el) => el.scrollIntoView({ block: 'center' }));
    },
    clip: { union: [{ text: 'How to connect', exact: true }, { text: /^Channel id \(like/ }, { css: 'label.ant-radio-button-wrapper:has-text("Bot token")' }] },
    clipPadding: 56,
    annotations: [
      { target: { css: 'label.ant-radio-button-wrapper:has-text("Bot token")' }, kind: 'box', label: '1', side: 'top' },
      { target: { placeholder: 'xoxb-…' }, kind: 'box', label: '2', side: 'right' },
      { target: { placeholder: '#deploys or C0123ABC' }, kind: 'box', label: '3', side: 'right' },
    ],
  },
  {
    id: 'events-select',
    route: ROUTE,
    alt: 'The Which events and Which objects fields of a destination; the box marks the event kinds, the bucket, the prefix and the include and exclude globs.',
    setup: async (page) => {
      const card = await addDestination(page, 'releases-chat', 'Slack');
      await card.getByPlaceholder('https://hooks.slack.com/services/T000/B000/xxxx').fill('https://hooks.slack.com/services/T000/B000/XXXX');
      await card.getByRole('checkbox', { name: 'ObjectCreated' }).check();
      await card.getByRole('textbox', { name: 'Bucket' }).fill('releases');
      await card.getByPlaceholder('*.zip').fill('firmware/**');
      await card.getByPlaceholder('*.tmp').fill('**/*.tmp');
      await blur(page);
      await page.getByText('Which events', { exact: true }).evaluate((el) => {
        el.scrollIntoView({ block: 'start' });
        window.scrollBy(0, -32);
      });
    },
    viewport: { width: 1040, height: 1000 },
    annotations: [
      {
        target: { union: [{ text: 'Which events', exact: true }, { placeholder: '*.tmp' }] },
        kind: 'box',
      },
    ],
  },
  {
    id: 'events-log-requeue',
    route: '/_/admin/integrations/event-outbox',
    // Wide enough for the Action column of the table; cropped to the table.
    viewport: { width: 1440, height: 800 },
    clip: { union: [{ placeholder: 'Search loaded rows...' }, { text: /^1-\d+ of \d+$/ }, { role: 'button', name: /^(sync )?Requeue$/, nth: 0 }] },
    clipPadding: 32,
    alt: 'The Event log lists an event whose delivery failed; the arrow points at the Requeue button of that row.',
    setup: async (page) => {
      const headers = { Origin: BASE };
      const put = await page.request.put('/_/api/admin/config/section/advanced', {
        headers,
        data: {
          event_delivery: {
            enabled: true,
            // Port 9 (discard) is closed: every attempt fails at once.
            destinations: [{ name: 'events', type: 'webhook', url: 'http://127.0.0.1:9/deltaglider' }],
            allow_local: true,
            max_attempts: 1,
            tick_interval: '1s',
          },
        },
      });
      if (!put.ok()) throw new Error(`event_delivery: HTTP ${put.status()} ${await put.text()}`);
      const s3 = new S3Client({
        endpoint: BASE,
        region: 'us-east-1',
        forcePathStyle: true,
        credentials: {
          accessKeyId: process.env.E2E_ACCESS_KEY ?? 'qa-admin-key',
          secretAccessKey: process.env.E2E_SECRET_KEY ?? 'qa-admin-secret-0123456789',
        },
      });
      const failed = async () => {
        const r = await page.request.get('/_/api/admin/event-outbox?limit=50');
        return ((await r.json()) as { counts?: { failed?: number } }).counts?.failed ?? 0;
      };
      // One probe for both themes: the second capture must see the same rows.
      if ((await failed()) === 0) {
        await s3.send(new PutObjectCommand({ Bucket: 'releases', Key: 'reports/probe.txt', Body: 'probe\n' }));
      }
      s3.destroy();
      const end = Date.now() + 60_000;
      for (;;) {
        // Two rows: the upload, and the copy that event-driven replication
        // makes into releases-dr (its event arrives a moment later).
        if ((await failed()) >= 2) break;
        if (Date.now() > end) throw new Error('events-log-requeue: no failed event after 60 s');
        await new Promise((res) => setTimeout(res, 500));
      }
      await page.reload();
      // Show the failed rows only, so the first Requeue button is enabled.
      await page.getByRole('combobox', { name: 'Status filter' }).click();
      await page.locator('.ant-select-item-option', { hasText: /^Failed/ }).click();
      await requeue(page).first().waitFor();
    },
    annotations: [{ target: { role: 'button', name: /^(sync )?Requeue$/, nth: 0 }, kind: 'arrow', side: 'left' }],
  },
];
