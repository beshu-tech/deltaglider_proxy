/**
 * QA pass, Event Delivery on the new interface (?ui=next), against a real proxy and a local HTTP
 * receiver (scripts/qa-e2e.sh, bootstrap mode). Nightly; it skips itself without QA_REGRESSION=1.
 *
 * An upload reaches the receiver as a deltaglider.event.v2 POST with the configured header (the
 * server signs nothing, so the header is the receiver's only proof). With delivery off, an upload
 * reaches nobody. A 500 answer fails the event, the Event Log shows it as Failed, and Requeue sends
 * it again. The proxy has no Test Delivery route, so there is no test of one.
 */
import * as http from 'node:http';
import type { AddressInfo } from 'node:net';
import { test, expect, type Locator, type Page } from './fixtures';
import { S3Client, CreateBucketCommand, DeleteBucketCommand, DeleteObjectCommand, ListObjectsV2Command, PutObjectCommand } from '@aws-sdk/client-s3';

const PASSWORD = 'testpass';
const BASE = process.env.PLAYWRIGHT_BASE_URL ?? 'http://127.0.0.1:18600';
const ACCESS_KEY = process.env.QA_ACCESS_KEY ?? 'qa-admin-key';
const SECRET_KEY = process.env.QA_SECRET_KEY ?? 'qa-admin-secret-0123456789';
const SUFFIX = Date.now().toString(36);
const BUCKET = `qa-dlv-${SUFFIX}`;
const HOOK = 'qa-hook';
const TOKEN = `Bearer qa-${SUFFIX}`;
const DELIVERY = '/_/admin/integrations/event-delivery?ui=next';

test.skip(!process.env.QA_REGRESSION, 'QA pass: run with QA_REGRESSION=1');
test.describe.configure({ mode: 'serial', timeout: 120_000 });
test.use({ actionTimeout: 15_000 });

const s3 = new S3Client({ endpoint: BASE, region: 'us-east-1', forcePathStyle: true, credentials: { accessKeyId: ACCESS_KEY, secretAccessKey: SECRET_KEY } });
const put = (key: string) => s3.send(new PutObjectCommand({ Bucket: BUCKET, Key: key, Body: `${key}\n` }));

interface Received { path: string; auth: string | undefined; body: { schema?: string; event?: { kind?: string; bucket?: string; key?: string } } }
const received: Received[] = [];
const keysAt = (path: string) => received.filter((r) => r.path === path).map((r) => r.body.event?.key);
// `/ok` answers 200, `/fail` answers 500. Two servers: a URL change to the other port asks for the stored header again.
const listener = (req: http.IncomingMessage, res: http.ServerResponse) => {
  let raw = '';
  req.on('data', (c: Buffer) => (raw += c.toString()));
  req.on('end', () => {
    received.push({ path: req.url ?? '', auth: req.headers.authorization, body: JSON.parse(raw || '{}') as Received['body'] });
    res.writeHead(req.url === '/fail' ? 500 : 200, { 'content-type': 'text/plain' });
    res.end(req.url === '/fail' ? 'qa receiver refused' : 'ok');
  });
};
const receiver = http.createServer(listener);
const other = http.createServer(listener);
let url = '';
let otherUrl = '';
const SECTION = '/_/api/admin/config/section/advanced';
type Wire = { enabled?: boolean; allow_local?: boolean; tick_interval?: string; max_attempts?: number; destinations?: Array<{ name?: string }> };
let before: Wire = {};

async function listen(server: http.Server): Promise<string> {
  await new Promise<void>((r) => server.listen(0, '127.0.0.1', r));
  return `http://127.0.0.1:${(server.address() as AddressInfo).port}`;
}
async function readDelivery(page: Page): Promise<{ wire: Wire; etag: string }> {
  const res = await page.request.get(SECTION);
  return { wire: ((await res.json()) as { event_delivery?: Wire }).event_delivery ?? {}, etag: res.headers().etag ?? '' };
}

test.beforeAll(async ({ browser }) => {
  url = await listen(receiver);
  otherUrl = await listen(other);
  await s3.send(new CreateBucketCommand({ Bucket: BUCKET }));
  const page = await browser.newPage();
  await signIn(page, DELIVERY);
  await expect(page.getByRole('heading', { level: 1, name: 'Event Delivery' })).toBeVisible({ timeout: 30_000 });
  before = (await readDelivery(page)).wire;
  await page.close();
});
// Puts back what the tests changed: the switches, Check Every, Attempts and qa-hook; the bucket goes.
test.afterAll(async ({ browser }) => {
  const page = await browser.newPage();
  await signIn(page, DELIVERY);
  await expect(page.getByRole('heading', { level: 1, name: 'Event Delivery' })).toBeVisible({ timeout: 30_000 });
  const now = await readDelivery(page);
  const body = {
    enabled: before.enabled ?? false,
    allow_local: before.allow_local ?? false,
    tick_interval: before.tick_interval ?? null,
    max_attempts: before.max_attempts ?? null,
    destinations: (now.wire.destinations ?? []).filter((d) => d.name !== HOOK),
  };
  const res = await page.request.put(SECTION, { data: { event_delivery: body }, headers: { 'if-match': now.etag } });
  expect(res.ok(), await res.text()).toBe(true);
  const after = (await readDelivery(page)).wire;
  const restored = (w: Wire) => ({ enabled: w.enabled ?? false, allow_local: w.allow_local ?? false, tick_interval: w.tick_interval, max_attempts: w.max_attempts, names: (w.destinations ?? []).map((d) => d.name) });
  expect(restored(after)).toEqual(restored(before));
  await page.close();
  const listed = await s3.send(new ListObjectsV2Command({ Bucket: BUCKET }));
  for (const o of listed.Contents ?? []) await s3.send(new DeleteObjectCommand({ Bucket: BUCKET, Key: o.Key }));
  await s3.send(new DeleteBucketCommand({ Bucket: BUCKET }));
  await Promise.all([new Promise((r) => receiver.close(r)), new Promise((r) => other.close(r))]);
});

async function signIn(page: Page, to: string) {
  await page.goto(to);
  await page.getByRole('textbox', { name: 'Admin password' }).fill(PASSWORD);
  await page.getByRole('button', { name: 'Sign In' }).click();
}
const switchRow = (page: Page, name: RegExp) => page.locator('label.kit-row').filter({ has: page.getByRole('switch', { name }) });
async function confirm(page: Page, title: string, verb: string): Promise<Locator> {
  const ask = page.getByRole('alertdialog', { name: title });
  await expect(ask).toBeVisible();
  await ask.getByRole('button', { name: verb }).click();
  await expect(ask).toBeHidden({ timeout: 15_000 });
  return ask;
}
async function setDelivery(page: Page, on: boolean) {
  await switchRow(page, /Send Events/).click();
  await confirm(page, on ? 'Turn Delivery On?' : 'Turn Delivery Off?', on ? 'Turn On' : 'Turn Off');
  await expect(page.getByRole('switch', { name: /Send Events/ })).toBeChecked({ checked: on });
}
/** Moves qa-hook to `origin` + `path`; a stored header does not follow a new URL, so the dialog asks for it again. */
async function setUrl(page: Page, origin: string, path: string) {
  await page.getByRole('button', { name: `${HOOK} Menu` }).click();
  await page.getByRole('menuitem', { name: 'Edit Destination…' }).click();
  const dialog = page.getByRole('dialog', { name: `Edit Destination ${HOOK}` });
  await dialog.getByRole('textbox', { name: 'URL' }).fill(`${origin}${path}`);
  await expect(dialog.getByText('The URL changed, so the stored value of Authorization does not go to it', { exact: false })).toBeVisible();
  await dialog.getByLabel('Authorization', { exact: true }).fill(TOKEN);
  await dialog.getByRole('button', { name: 'Save' }).click();
  await expect(dialog).toBeHidden({ timeout: 15_000 });
}

test('an upload reaches the receiver with its header; with delivery off nothing is sent', async ({ page }) => {
  await signIn(page, DELIVERY);
  await expect(page.getByRole('heading', { level: 1, name: 'Event Delivery' })).toBeVisible({ timeout: 30_000 });

  await switchRow(page, /Allow Local Receivers/).click();
  await confirm(page, 'Allow Local Receivers?', 'Allow');

  await page.getByRole('button', { name: /Delivery Tuning/ }).click();
  const tuning = page.getByRole('dialog', { name: 'Delivery Tuning' });
  await tuning.getByRole('textbox', { name: 'Check Every' }).fill('1s');
  await tuning.getByRole('textbox', { name: 'Attempts' }).fill('1');
  await tuning.getByRole('button', { name: 'Save' }).click();
  await expect(tuning).toBeHidden({ timeout: 15_000 });

  await page.getByRole('button', { name: 'Add Destination…' }).click();
  const add = page.getByRole('dialog', { name: 'Add Destination' });
  await add.getByRole('textbox', { name: 'Name' }).fill(HOOK);
  await add.getByRole('textbox', { name: 'URL' }).fill(`${url}/ok`);
  await add.getByRole('button', { name: 'Add Header' }).click();
  await add.getByRole('textbox', { name: 'Header Name 1' }).fill('Authorization');
  await add.getByLabel('Header Value 1', { exact: true }).fill(TOKEN);
  await add.getByRole('textbox', { name: 'Bucket' }).fill(BUCKET);
  await add.getByRole('button', { name: 'Add Destination' }).click();
  await expect(add).toBeHidden({ timeout: 15_000 });
  // The list shows the receiver, never the header value.
  await expect(page.getByText(HOOK, { exact: true })).toBeVisible();
  await expect(page.locator('main')).not.toContainText(TOKEN);

  // A test event goes out while delivery is off, with the stored header.
  await page.getByRole('button', { name: `${HOOK} Menu` }).click();
  await page.getByRole('menuitem', { name: 'Send Test Event' }).click();
  await expect(page.getByText(`${HOOK} took the test event`)).toBeVisible({ timeout: 15_000 });
  const probe = received.find((r) => r.body.event?.kind === 'DeliveryTest');
  expect(probe?.auth).toBe(TOKEN);

  await setDelivery(page, true);
  await put('a.txt');
  await expect.poll(() => keysAt('/ok'), { timeout: 30_000 }).toContain('a.txt');
  const a = received.find((r) => r.body.event?.key === 'a.txt')!;
  expect(a.auth).toBe(TOKEN);
  expect(a.body.schema).toBe('deltaglider.event.v2');
  expect(a.body.event).toMatchObject({ kind: 'ObjectCreated', bucket: BUCKET, key: 'a.txt' });

  // Off: the upload reaches nobody. Then on: a later upload arrives, and nothing waits behind it.
  await setDelivery(page, false);
  await put('off.txt');
  await setDelivery(page, true);
  await put('after.txt');
  await expect.poll(() => keysAt('/ok'), { timeout: 30_000 }).toContain('after.txt');
  const waiting = async () => {
    const body = (await (await page.request.get('/_/api/admin/event-outbox?limit=1')).json()) as { counts: { pending: number; in_progress: number } };
    return body.counts.pending + body.counts.in_progress;
  };
  await expect.poll(waiting, { timeout: 30_000 }).toBe(0);
  expect(received.map((r) => r.body.event?.key)).not.toContain('off.txt');
});

test('a 500 answer fails the event; the Event Log shows Failed, and Requeue sends it again', async ({ page }) => {
  await signIn(page, DELIVERY);
  await expect(page.getByText(HOOK, { exact: true })).toBeVisible({ timeout: 30_000 });
  await setUrl(page, otherUrl, '/fail');
  await put('b.txt');
  await expect.poll(() => keysAt('/fail'), { timeout: 30_000 }).toContain('b.txt');
  expect(received.find((r) => r.path === '/fail')?.auth).toBe(TOKEN);

  await page.goto(`/_/admin/integrations/event-outbox?ui=next&q=b.txt`);
  const row = page.getByRole('row').filter({ hasText: `${BUCKET}/b.txt` });
  await expect(row.getByText('Failed', { exact: true })).toBeVisible({ timeout: 30_000 });
  await expect(row).toContainText('500');
  expect(keysAt('/ok')).not.toContain('b.txt');

  await page.goto(DELIVERY);
  await expect(page.getByText(HOOK, { exact: true })).toBeVisible({ timeout: 30_000 });
  await setUrl(page, url, '/ok');
  await page.goto(`/_/admin/integrations/event-outbox?ui=next&q=b.txt`);
  await row.getByRole('button', { name: 'Requeue' }).click();
  await expect.poll(() => keysAt('/ok'), { timeout: 30_000 }).toContain('b.txt');
  // The log reads the new state only on a refresh.
  await switchRow(page, /Refresh Automatically/).click();
  await expect(row.getByText('Delivered', { exact: true })).toBeVisible({ timeout: 30_000 });
});
